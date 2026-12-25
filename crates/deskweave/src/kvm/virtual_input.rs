// SPDX-License-Identifier: GPL-3.0-only

//! Moves the pointer and types here through a virtual pointer and a virtual keyboard: the protocols of sway, labwc,
//! Hyprland and others. Such a keyboard brings its own keymap, and says itself which modifiers are held.

use std::collections::HashMap;
use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
use std::io::{self, ErrorKind, Write};
use std::os::fd::{AsFd, BorrowedFd, FromRawFd, OwnedFd};
use std::os::unix::fs::FileExt;
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use tokio::io::Interest;
use tokio::io::unix::AsyncFd;
use tokio::time::timeout;
use wayland_client::backend::WaylandError;
use wayland_client::protocol::wl_callback::{self, WlCallback};
use wayland_client::protocol::wl_keyboard::{self, KeymapFormat, WlKeyboard};
use wayland_client::protocol::wl_output::WlOutput;
use wayland_client::protocol::wl_pointer::{Axis, AxisSource, ButtonState};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::{self, WlSeat};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, WEnum, delegate_noop};
use wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_manager_v1::ZxdgOutputManagerV1;
use wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_v1::{self, ZxdgOutputV1};
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1;
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1;
use wayland_protocols_wlr::virtual_pointer::v1::client::zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1;
use wayland_protocols_wlr::virtual_pointer::v1::client::zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1;

use super::crossing::{desktop, landing_point};
use super::lane::ScrollAxis;
use super::late::{Late, Reader, to_write};
use super::receiver::{Edge, InjectOp, ScreenRect};

/// One click of a wheel in the pixels of `wl_pointer.axis`, as libinput has it.
const CLICK: f64 = 15.0;
const ANSWER: Duration = Duration::from_secs(3);
/// A keymap with four layouts has 80 KB.
const MAX_KEYMAP: u32 = 1 << 20;
/// Until a keyboard was seen. The desktop fills this in from its own files.
const PLAIN: &str = "xkb_keymap { xkb_keycodes { include \"evdev+aliases(qwerty)\" }; \
    xkb_types { include \"complete\" }; xkb_compat { include \"complete\" }; \
    xkb_symbols { include \"pc+us+inet(evdev)\" }; };";
/// The modifier `Lock`, which is Caps Lock.
const LOCK: u32 = 2;
const SHIFT: u32 = 1;
const NUM: u32 = 16;

/// The keys that change a modifier: which bit, and whether it is a lock.
type Modifiers = HashMap<u16, (u32, bool)>;

/// Those of [`PLAIN`]: Shift, Control, Alt, Super, Caps Lock and Num Lock.
fn plain() -> Modifiers {
    let held = [
        (42, 1),
        (54, 1),
        (29, 4),
        (97, 4),
        (56, 8),
        (100, 8),
        (125, 64),
        (126, 64),
    ];
    let held = held.map(|(code, bit)| (code, (bit, false)));
    let locks = [(58, (LOCK, true)), (69, (NUM, true))];
    held.into_iter().chain(locks).collect()
}

/// The keysyms that change a modifier, with their numbers, and whether it can be a lock.
const KEYSYMS: [(&str, u32, bool); 18] = [
    ("Shift_L", 0xffe1, false),
    ("Shift_R", 0xffe2, false),
    ("Control_L", 0xffe3, false),
    ("Control_R", 0xffe4, false),
    ("Caps_Lock", 0xffe5, true),
    ("Shift_Lock", 0xffe6, true),
    ("Meta_L", 0xffe7, false),
    ("Meta_R", 0xffe8, false),
    ("Alt_L", 0xffe9, false),
    ("Alt_R", 0xffea, false),
    ("Super_L", 0xffeb, false),
    ("Super_R", 0xffec, false),
    ("Hyper_L", 0xffed, false),
    ("Hyper_R", 0xffee, false),
    ("Mode_switch", 0xff7e, false),
    ("Num_Lock", 0xff7f, true),
    ("ISO_Level3_Shift", 0xfe03, false),
    ("ISO_Level5_Shift", 0xfe11, false),
];

/// Its place in [`KEYSYMS`]. Newer versions of libxkbcommon write numbers, older ones names.
fn modifier(sym: &str) -> Option<usize> {
    let number = sym.strip_prefix("0x");
    let number = number.and_then(|hex| u32::from_str_radix(hex, 16).ok());
    let mut all = KEYSYMS.iter();
    all.position(|k| number.map_or(k.0 == sym, |n| k.1 == n))
}

/// From the text that libxkbcommon writes. `None`: it is not that of a whole keyboard. The desktop also sends the
/// keymap of each other virtual keyboard, which may have one key.
fn modifiers_of(keymap: &str) -> Option<Modifiers> {
    let real = [
        "Shift", "Lock", "Control", "Mod1", "Mod2", "Mod3", "Mod4", "Mod5",
    ];
    let is_word = |c: char| c == '_' || c.is_alphanumeric();
    let (mut codes, mut syms, mut bits) = (HashMap::new(), Vec::new(), HashMap::new());
    for part in keymap.split(';') {
        if let Some((_, map)) = part.split_once("modifier_map ") {
            let mut words = map.split(|c| !is_word(c) && !"+-".contains(c));
            let bit = words.next().and_then(|m| real.iter().position(|r| *r == m));
            for name in words.filter(|w| !w.is_empty()) {
                bits.extend(bit.map(|bit| (name, 1_u32 << bit)));
            }
        } else if let Some((name, rest)) = part
            .split_once("key <")
            .and_then(|(_, k)| k.split_once('>'))
        {
            // `[ Shift_L, ...` or `symbols[1]= [ Shift_L, ...`: the first one of the first layout.
            let is_index = |p: &&str| {
                p.split_once(']')
                    .is_some_and(|(_, r)| r.trim_start().starts_with('='))
            };
            let sym = rest.split('[').skip(1).find(|p| !is_index(p));
            let sym = sym.and_then(|p| p.trim_start().split(|c| !is_word(c)).next());
            syms.extend(
                sym.filter(|s| !s.is_empty() && *s != "NoSymbol")
                    .map(|s| (name, modifier(s))),
            );
        } else if let Some((name, code)) = part.split_once('=')
            && let Some((_, name)) = name.split_once('<')
            && let Some(code) = code
                .trim()
                .parse::<u16>()
                .ok()
                .and_then(|c| c.checked_sub(8))
        {
            codes.insert(name.trim_end().trim_end_matches('>'), code);
        }
    }
    let has = |code: u16| syms.iter().any(|(name, _)| codes.get(name) == Some(&code));
    // 1, Q, A and Z. In a few layouts one of them is empty.
    if [2, 16, 30, 44]
        .into_iter()
        .filter(|code| has(*code))
        .count()
        < 3
    {
        return None;
    }
    let mut keys = Modifiers::new();
    for (name, sym) in &syms {
        let Some(sym) = *sym else { continue };
        // Right Alt with `ISO_Level3_Shift` stands in no `modifier_map`, but another key with it does.
        let same = || {
            syms.iter()
                .find(|(n, s)| *s == Some(sym) && bits.contains_key(n))
        };
        let bit = bits.get(name).or_else(|| bits.get(same()?.0));
        if let (Some(bit), Some(code)) = (bit, codes.get(name)) {
            let (name, _, is_lock) = KEYSYMS[sym];
            // In `de(neo)` left Shift also stands under `Lock`, for Shift with Shift.
            let bit = if name.starts_with("Shift") {
                SHIFT
            } else {
                *bit
            };
            // Caps Lock can be one more Control, which is only held.
            let is_lock = is_lock && bit & (SHIFT | LOCK | NUM) != 0;
            keys.insert(*code, (bit, is_lock));
        }
    }
    let has_shift = [42, 54]
        .iter()
        .any(|code| keys.get(code).is_some_and(|k| k.0 == SHIFT));
    has_shift.then_some(keys)
}

struct Output {
    name: u32,
    output: WlOutput,
    xdg: Option<ZxdgOutputV1>,
    /// Where it is, with its scaling counted.
    screen: ScreenRect,
}

/// What the desktop has told.
#[derive(Default)]
struct Seen {
    seat: Option<WlSeat>,
    pointers: Option<ZwlrVirtualPointerManagerV1>,
    keyboards: Option<ZwpVirtualKeyboardManagerV1>,
    keyboard: Option<WlKeyboard>,
    /// New, and not looked at yet.
    keymap: Option<(OwnedFd, u32)>,
    places: Option<ZxdgOutputManagerV1>,
    outputs: Vec<Output>,
    is_synced: bool,
}

pub struct VirtualInput {
    conn: Connection,
    /// The same socket once more, for tokio.
    socket: AsyncFd<UnixStream>,
    queue: EventQueue<Seen>,
    seen: Seen,
    pointer: ZwlrVirtualPointerV1,
    keys: ZwpVirtualKeyboardV1,
    modifiers: Modifiers,
    /// Which of the locks are on, by their bits.
    locked: u32,
    /// Only a hash of the text, which has 60 KB.
    keymap: u64,
    start: Instant,
    late: Late,
}

fn text(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn is_later(e: &WaylandError) -> bool {
    matches!(e, WaylandError::Io(e) if e.kind() == ErrorKind::WouldBlock)
}

fn flush(conn: &Connection) -> Result<bool, String> {
    match conn.flush() {
        Err(e) if is_later(&e) => Ok(false),
        done => done.map(|()| true).map_err(text),
    }
}

/// Can be dropped at any time.
async fn step(
    conn: &Connection,
    socket: &AsyncFd<UnixStream>,
    queue: &mut EventQueue<Seen>,
    seen: &mut Seen,
) -> Result<(), String> {
    while queue.dispatch_pending(seen).map_err(text)? == 0 {
        let Some(guard) = conn.prepare_read() else {
            continue;
        };
        let mut ready = socket.readable().await.map_err(text)?;
        match guard.read() {
            Err(e) if is_later(&e) => ready.clear_ready(),
            done => drop(done.map_err(text)?),
        }
    }
    Ok(())
}

/// Waits until the desktop has done all that was written.
async fn sync(
    conn: &Connection,
    socket: &AsyncFd<UnixStream>,
    queue: &mut EventQueue<Seen>,
    seen: &mut Seen,
) -> Result<(), String> {
    seen.is_synced = false;
    conn.display().sync(&queue.handle(), ());
    while !seen.is_synced {
        flush(conn)?;
        step(conn, socket, queue, seen).await?;
    }
    Ok(())
}

impl VirtualInput {
    /// `Err`: this desktop does not have both.
    pub async fn open() -> Result<Self, String> {
        Self::on(Connection::connect_to_env().map_err(text)?).await
    }

    async fn on(conn: Connection) -> Result<Self, String> {
        let socket = conn.as_fd().try_clone_to_owned().map_err(text)?;
        let socket = UnixStream::from(socket);
        socket.set_nonblocking(true).map_err(text)?;
        // Not for writing: each time that the desktop reads would wake us.
        // SAFETY: the `AsyncFd` owns the socket, and nobody takes it out or changes it.
        let socket = unsafe { AsyncFd::register_with_interest(socket, Interest::READABLE) };
        let socket = socket.map_err(text)?;
        let mut queue = conn.new_event_queue();
        let qh = queue.handle();
        conn.display().get_registry(&qh, ());
        let mut seen = Seen::default();
        let start = async {
            // What there is; the keyboard and the places of the screens; the keymap.
            for _ in 0..3 {
                sync(&conn, &socket, &mut queue, &mut seen).await?;
            }
            Ok::<_, String>(())
        };
        timeout(ANSWER, start)
            .await
            .map_err(|_| "the desktop does not answer")??;
        let (Some(pointers), Some(keyboards), Some(seat)) =
            (&seen.pointers, &seen.keyboards, &seen.seat)
        else {
            return Err("no virtual pointer and keyboard".into());
        };
        let pointer = pointers.create_virtual_pointer(Some(seat), &qh, ());
        let keys = keyboards.create_virtual_keyboard(seat, &qh, ());
        let mut new = Self {
            conn,
            socket,
            queue,
            seen,
            pointer,
            keys,
            modifiers: plain(),
            locked: 0,
            keymap: 0,
            start: Instant::now(),
            late: Late::default(),
        };
        new.follow_keymap();
        if new.keymap == 0 {
            let plain = in_memory(PLAIN).map_err(text)?;
            new.take_keymap(&plain, PLAIN.len() as u32 + 1);
        }
        flush(&new.conn)?;
        Ok(new)
    }

    /// The layout of this computer counts, also if it is changed. The desktop sends us our own, too.
    fn follow_keymap(&mut self) {
        let Some((fd, size)) = self.seen.keymap.take() else {
            return;
        };
        let mut bytes = vec![0; size.min(MAX_KEYMAP) as usize];
        let file = std::fs::File::from(fd);
        if let Err(e) = file.read_exact_at(&mut bytes, 0) {
            log::warn!("kvm: a keymap that cannot be read: {e}");
            return;
        }
        let hash = BuildHasherDefault::<DefaultHasher>::default().hash_one(&bytes);
        if hash == self.keymap {
            return;
        }
        // What cannot be used changes nothing.
        let Some(modifiers) = modifiers_of(&String::from_utf8_lossy(&bytes)) else {
            log::debug!("kvm: a keymap of a part of a keyboard");
            return;
        };
        (self.modifiers, self.keymap) = (modifiers, hash);
        self.take_keymap(&file.into(), size);
    }

    fn take_keymap(&self, keymap: &OwnedFd, size: u32) {
        let format = KeymapFormat::XkbV1 as u32;
        self.keys.keymap(format, keymap.as_fd(), size);
        self.tell_modifiers(self.late.keys());
    }

    fn tell_modifiers(&self, held: impl Iterator<Item = u16>) {
        let bits = held.filter_map(|code| self.modifiers.get(&code));
        let held = bits.filter(|(_, is_lock)| !is_lock);
        let held = held.fold(0, |all, (bit, _)| all | bit);
        // The first layout, if the keymap has several.
        self.keys.modifiers(held, 0, self.locked, 0);
    }

    fn key(&mut self, time: u32, code: u16, pressed: bool) {
        self.keys.key(time, code.into(), pressed.into());
        let Some((bit, is_lock)) = self.modifiers.get(&code) else {
            return;
        };
        if *is_lock && pressed {
            self.locked ^= bit;
        }
        let others = self.late.keys().filter(|held| *held != code);
        self.tell_modifiers(others.chain(pressed.then_some(code)));
    }

    fn caps_lock(&mut self, on: bool) {
        // The user may have made another key of it.
        let is_there = self.modifiers.values().any(|k| *k == (LOCK, true));
        let locked = if on && is_there { LOCK } else { 0 };
        if self.locked & LOCK != locked {
            self.locked ^= LOCK;
            self.tell_modifiers(self.late.keys());
        }
    }

    fn enter(&self, time: u32, edge: Edge, position: f64) -> Option<()> {
        let screens: Vec<ScreenRect> = self.seen.outputs.iter().map(|o| o.screen).collect();
        let (x, y) = landing_point(&screens, edge, position)?;
        // Counted from the corner of the smallest box around all of them.
        let all = desktop(&screens);
        let (x, y) = (x.abs_diff(all.x), y.abs_diff(all.y));
        self.pointer
            .motion_absolute(time, x, y, all.width, all.height);
        Some(())
    }

    fn scroll(&self, time: u32, axis: ScrollAxis, value: f64, clicks: Option<i32>) {
        let axis = match axis {
            ScrollAxis::Vertical => Axis::VerticalScroll,
            ScrollAxis::Horizontal => Axis::HorizontalScroll,
        };
        let source = match clicks {
            Some(clicks) => {
                self.pointer.axis_discrete(time, axis, value, clicks);
                AxisSource::Wheel
            }
            None => {
                self.pointer.axis(time, axis, value);
                AxisSource::Continuous
            }
        };
        // Not before: sway takes it for the axis that came last.
        self.pointer.axis_source(source);
    }

    /// libwayland drops what it has not read when somebody hangs up, so this waits until the desktop has done all.
    pub async fn close(mut self) {
        let done = async {
            while !self.go_on()? {
                let socket = to_write(self.socket()).map_err(text)?;
                socket.writable().await.map_err(text)?;
            }
            sync(&self.conn, &self.socket, &mut self.queue, &mut self.seen).await
        };
        if let Err(e) = done.await {
            log::debug!("kvm: the last input may be lost: {e}");
        }
    }
}

impl Reader for VirtualInput {
    fn late(&self) -> &Late {
        &self.late
    }

    fn late_mut(&mut self) -> &mut Late {
        &mut self.late
    }

    fn socket(&self) -> BorrowedFd<'_> {
        self.socket.get_ref().as_fd()
    }

    fn flush(&self) -> Result<bool, String> {
        flush(&self.conn)
    }

    fn write(&mut self, op: InjectOp) -> bool {
        // It has no beginning, only a distance.
        let time = self.start.elapsed().as_millis() as u32;
        match op {
            InjectOp::Key { code, pressed } => {
                self.key(time, code, pressed);
                return true;
            }
            InjectOp::CapsLock { on } => {
                self.caps_lock(on);
                return true;
            }
            InjectOp::KeyRepeat { .. } => return false,
            InjectOp::Move { dx, dy } => self.pointer.motion(time, dx, dy),
            InjectOp::Button { code, pressed } => {
                let state = match pressed {
                    true => ButtonState::Pressed,
                    false => ButtonState::Released,
                };
                self.pointer.button(time, code.into(), state);
            }
            InjectOp::Scroll { axis, v120 } => {
                // These protocols know only whole clicks. The parts of a fine wheel go out like those of a touchpad.
                let clicks = (v120 % 120 == 0).then_some(v120 / 120);
                self.scroll(time, axis, f64::from(v120) / 120.0 * CLICK, clicks);
            }
            InjectOp::ScrollSmooth { axis, value } => self.scroll(time, axis, value, None),
            InjectOp::Warp { edge, position } => {
                // That of the last computer. If this one tells its own, that comes right after.
                self.caps_lock(false);
                if self.enter(time, edge, position).is_none() {
                    return false;
                }
            }
        }
        self.pointer.frame();
        true
    }

    async fn step(&mut self) -> Result<(), String> {
        step(&self.conn, &self.socket, &mut self.queue, &mut self.seen).await?;
        self.follow_keymap();
        Ok(())
    }
}

/// A file without a name, which ends with a zero.
fn in_memory(text: &str) -> io::Result<OwnedFd> {
    // SAFETY: the name ends with a zero.
    let fd = unsafe { libc::memfd_create(c"keymap".as_ptr(), libc::MFD_CLOEXEC) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: it is new, and ours alone.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    let mut file = std::fs::File::from(fd);
    file.write_all(text.as_bytes())?;
    file.write_all(&[0])?;
    Ok(file.into())
}

impl Seen {
    /// Asks where the screens are, as far as nobody has asked yet.
    fn ask_places(&mut self, qh: &QueueHandle<Self>) {
        let Some(places) = &self.places else {
            return;
        };
        for o in self.outputs.iter_mut().filter(|o| o.xdg.is_none()) {
            o.xdg = Some(places.get_xdg_output(&o.output, qh, o.name));
        }
    }
}

impl Dispatch<WlRegistry, ()> for Seen {
    fn event(
        seen: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        (): &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } => match interface.as_str() {
                "wl_seat" if seen.seat.is_none() => {
                    seen.seat = Some(registry.bind(name, version.min(7), qh, ()));
                }
                "zwlr_virtual_pointer_manager_v1" => {
                    seen.pointers = Some(registry.bind(name, 1, qh, ()));
                }
                "zwp_virtual_keyboard_manager_v1" => {
                    seen.keyboards = Some(registry.bind(name, 1, qh, ()));
                }
                "zxdg_output_manager_v1" => {
                    seen.places = Some(registry.bind(name, version.min(3), qh, ()));
                    seen.ask_places(qh);
                }
                "wl_output" => {
                    seen.outputs.push(Output {
                        name,
                        output: registry.bind(name, 1, qh, ()),
                        xdg: None,
                        screen: ScreenRect {
                            x: 0,
                            y: 0,
                            width: 0,
                            height: 0,
                        },
                    });
                    seen.ask_places(qh);
                }
                _ => {}
            },
            wl_registry::Event::GlobalRemove { name } => {
                for gone in seen.outputs.extract_if(.., |o| o.name == name) {
                    gone.xdg.inspect(ZxdgOutputV1::destroy);
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<WlSeat, ()> for Seen {
    fn event(
        seen: &mut Self,
        seat: &WlSeat,
        event: wl_seat::Event,
        (): &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(has),
        } = event
        {
            if !has.contains(wl_seat::Capability::Keyboard) {
                seen.keyboard = None;
            } else if seen.keyboard.is_none() {
                seen.keyboard = Some(seat.get_keyboard(qh, ()));
            }
        }
    }
}

impl Dispatch<WlKeyboard, ()> for Seen {
    fn event(
        seen: &mut Self,
        _: &WlKeyboard,
        event: wl_keyboard::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_keyboard::Event::Keymap {
            format: WEnum::Value(KeymapFormat::XkbV1),
            fd,
            size,
        } = event
        {
            seen.keymap = Some((fd, size));
        }
    }
}

impl Dispatch<WlCallback, ()> for Seen {
    fn event(
        seen: &mut Self,
        _: &WlCallback,
        _: wl_callback::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        seen.is_synced = true;
    }
}

impl Dispatch<ZxdgOutputV1, u32> for Seen {
    fn event(
        seen: &mut Self,
        _: &ZxdgOutputV1,
        event: zxdg_output_v1::Event,
        name: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(output) = seen.outputs.iter_mut().find(|o| o.name == *name) else {
            return;
        };
        let screen = &mut output.screen;
        match event {
            zxdg_output_v1::Event::LogicalPosition { x, y } => (screen.x, screen.y) = (x, y),
            zxdg_output_v1::Event::LogicalSize { width, height } => {
                let size = |n: i32| u32::try_from(n).unwrap_or(0);
                (screen.width, screen.height) = (size(width), size(height));
            }
            _ => {}
        }
    }
}

delegate_noop!(Seen: ignore WlOutput);
delegate_noop!(Seen: ZxdgOutputManagerV1);
delegate_noop!(Seen: ZwlrVirtualPointerManagerV1);
delegate_noop!(Seen: ZwlrVirtualPointerV1);
delegate_noop!(Seen: ZwpVirtualKeyboardManagerV1);
delegate_noop!(Seen: ZwpVirtualKeyboardV1);

#[cfg(test)]
mod tests {
    use std::io::Read;
    use std::os::unix::net::UnixStream as Socket;
    use std::sync::mpsc::{Receiver, channel};

    use super::*;

    const US: &str = include_str!("keymaps/us.xkb");

    /// What libxkbcommon itself says about them. The first two have names, the others numbers.
    #[test]
    fn a_keymap_says_which_keys_are_modifiers() {
        let (third, fifth) = ((128, false), (32, false));
        let more = [(84, third), (195, fifth)];
        let neo = [(43, third), (58, third), (86, fifth), (100, fifth)];
        for (name, keymap, differs) in [
            ("us", US, &[][..]),
            ("neo", include_str!("keymaps/neo.xkb"), &neo),
            ("ucw", include_str!("keymaps/ucw.xkb"), &[]),
            // Right Alt stands in no `modifier_map`.
            ("ori", include_str!("keymaps/ori.xkb"), &[(100, third)]),
            // Right Alt is the third level only in the second layout.
            ("us,de", include_str!("keymaps/us_de.xkb"), &[]),
            (
                "caps:ctrl_modifier",
                include_str!("keymaps/caps_is_control.xkb"),
                &[(58, (4, false))],
            ),
            (
                "caps:shiftlock",
                include_str!("keymaps/shift_lock.xkb"),
                &[(58, (1, true))],
            ),
        ] {
            let mut want = plain();
            want.extend(more.iter().chain(differs).copied());
            if name == "neo" {
                want.remove(&69);
            }
            assert_eq!(modifiers_of(keymap), Some(want), "{name}");
        }
    }

    #[test]
    fn half_a_keyboard_does_not_count() {
        let symbols = US.find("xkb_symbols").expect("there");
        let one_less = US.replace("[ q, Q ]", "[ NoSymbol, NoSymbol ]");
        assert!(one_less != US && modifiers_of(&one_less).is_some());
        for text in [
            "",
            "\0",
            PLAIN,
            &US[..symbols],
            &US[..symbols + 100],
            &US.replace("Shift", "Lock"),
            &one_less.replace("[ a, A ]", "[ NoSymbol, NoSymbol ]"),
            // As `wtype x` makes it.
            "xkb_keymap { xkb_keycodes { <K1> = 9; }; xkb_symbols { key <K1> { [ x ] }; }; };",
        ] {
            assert_eq!(modifiers_of(text), None, "{text:?}");
        }
    }

    /// Has these, tells what it is asked, and answers only that it has done all (`wl_display.sync`).
    fn desktop(names: &'static [&str]) -> (Connection, Receiver<Vec<u8>>) {
        let (ours, mut its) = Socket::pair().expect("a socket");
        let (tell, asked) = channel();
        std::thread::spawn(move || {
            let mut head = [0; 8];
            while its.read_exact(&mut head).is_ok() {
                let what = u32::from_ne_bytes(head[4..].try_into().expect("4 bytes"));
                let mut body = vec![0; (what >> 16) as usize - 8];
                its.read_exact(&mut body).expect("the rest");
                let id = &body[..body.len().min(4)];
                let mut say = |event: u32, args: &[u8]| {
                    let size = 8 + args.len() as u32;
                    let head = [id, &(size << 16 | event).to_ne_bytes()].concat();
                    its.write_all(&[&head, args].concat()).expect("write");
                };
                match (
                    u32::from_ne_bytes(head[..4].try_into().expect("4 bytes")),
                    what & 0xffff,
                ) {
                    (1, 0) => say(0, &[0; 4]),
                    (1, 1) => {
                        for (number, name) in (1_u32..).zip(names) {
                            let mut text = name.as_bytes().to_vec();
                            text.resize((name.len() / 4 + 1) * 4, 0);
                            let size = name.len() as u32 + 1;
                            let start = [number.to_ne_bytes(), size.to_ne_bytes()].concat();
                            say(0, &[&start, &text[..], &1_u32.to_ne_bytes()].concat());
                        }
                    }
                    _ => {}
                }
                let _ = tell.send(body);
            }
        });
        (Connection::from_socket(ours).expect("connect"), asked)
    }

    #[tokio::test]
    async fn a_desktop_without_these_protocols_is_told_from_one_that_hangs() {
        for names in [
            &[][..],
            &["wl_seat", "zwp_virtual_keyboard_manager_v1"],
            &["wl_seat", "zwlr_virtual_pointer_manager_v1"],
        ] {
            let error = VirtualInput::on(desktop(names).0).await.err();
            assert_eq!(error.as_deref(), Some("no virtual pointer and keyboard"));
        }
        let (ours, _its) = Socket::pair().expect("a socket");
        let conn = Connection::from_socket(ours).expect("connect");
        tokio::time::pause();
        let since = tokio::time::Instant::now();
        let error = VirtualInput::on(conn).await.err();
        assert_eq!(error.as_deref(), Some("the desktop does not answer"));
        assert!(since.elapsed() < Duration::from_secs(5));
    }

    /// Without one the desktop would hang up at the first key.
    #[tokio::test]
    async fn a_keyboard_has_a_keymap_also_where_there_was_none() {
        let (conn, asked) = desktop(&[
            "wl_seat",
            "zwlr_virtual_pointer_manager_v1",
            "zwp_virtual_keyboard_manager_v1",
        ]);
        let _input = VirtualInput::on(conn).await.expect("it opens");
        // The format, and the size.
        let keymap = [1_u32.to_ne_bytes(), (PLAIN.len() as u32 + 1).to_ne_bytes()].concat();
        while asked
            .recv_timeout(Duration::from_secs(10))
            .expect("a keymap")
            != keymap
        {}
    }
}
