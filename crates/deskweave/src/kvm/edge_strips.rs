// SPDX-License-Identifier: GPL-3.0-only

//! The pointer at an edge on sway, labwc and others with a layer shell. Along each edge that leads somewhere lies a
//! see-through strip, 1 pixel thick. At the touch only the pointer is in it, and nothing is taken yet. When a push
//! crosses, the pointer is locked there and the keyboard comes to it. Nobody is asked, and the desktop takes all of it
//! away when this program ends.

use std::collections::VecDeque;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use tokio::io::unix::AsyncFd;
use tokio::time::timeout;
use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_callback::WlCallback;
use wayland_client::protocol::wl_compositor::WlCompositor;
use wayland_client::protocol::wl_keyboard::{self, WlKeyboard};
use wayland_client::protocol::wl_output::WlOutput;
use wayland_client::protocol::wl_pointer::{self, Axis, ButtonState, WlPointer};
use wayland_client::protocol::wl_region::WlRegion;
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::{self, WlSeat};
use wayland_client::protocol::wl_shm::{self, WlShm};
use wayland_client::protocol::wl_shm_pool::WlShmPool;
use wayland_client::protocol::wl_surface::{self, WlSurface};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, WEnum, delegate_noop};
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::{Shape, WpCursorShapeDeviceV1};
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_manager_v1::WpCursorShapeManagerV1;
use wayland_protocols::wp::keyboard_shortcuts_inhibit::zv1::client::zwp_keyboard_shortcuts_inhibit_manager_v1::ZwpKeyboardShortcutsInhibitManagerV1;
use wayland_protocols::wp::keyboard_shortcuts_inhibit::zv1::client::zwp_keyboard_shortcuts_inhibitor_v1::{self, ZwpKeyboardShortcutsInhibitorV1};
use wayland_protocols::wp::pointer_constraints::zv1::client::zwp_locked_pointer_v1::{self, ZwpLockedPointerV1};
use wayland_protocols::wp::pointer_constraints::zv1::client::zwp_pointer_constraints_v1::{Lifetime, ZwpPointerConstraintsV1};
use wayland_protocols::wp::relative_pointer::zv1::client::zwp_relative_pointer_manager_v1::ZwpRelativePointerManagerV1;
use wayland_protocols::wp::relative_pointer::zv1::client::zwp_relative_pointer_v1::{self, ZwpRelativePointerV1};
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;
use wayland_protocols::wp::viewporter::client::wp_viewporter::WpViewporter;
use wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_manager_v1::ZxdgOutputManagerV1;
use wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_v1::ZxdgOutputV1;
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_shell_v1::{Layer, ZwlrLayerShellV1};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::{self, Anchor, KeyboardInteractivity, ZwlrLayerSurfaceV1};
use wayland_protocols_wlr::virtual_pointer::v1::client::zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1;
use wayland_protocols_wlr::virtual_pointer::v1::client::zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1;

use super::crossing::{PUSH_GAP, desktop, in_top_corner, outer_edges, outward, position};
use super::hyprland_lock;
use super::lane::{EventKind, ScrollAxis};
use super::receiver::{Edge, ScreenRect};
use super::virtual_input::{in_memory, plain, scroll};
use super::wayland_capture::{Input, Told};
use super::wire::{Screens, flush, socket_of, step, sync, text};
use crate::task::wait_deadline;

/// Of a pixel. Wayland tells of a place in such parts.
const PART: u32 = 256;
const ANSWER: Duration = Duration::from_secs(3);
/// So long the desktop may take to give us the keyboard, and to take all of it back.
const LIMIT: Duration = Duration::from_secs(1);
/// So long after the last question for the lock the strip grows: sway 1.9 never gives one.
const LOCK: Duration = Duration::from_millis(30);
/// So long after a click or the wheel at the edge the strip lets the pointer through to the program under it.
const OPEN: Duration = Duration::from_millis(500);
/// So much of what the buttons do is kept while one is held. What is pressed after that is dropped, and its release with it.
const KEPT: usize = 40;
/// So many seconds this program may stand still while the input is ours. The desktop has no keys that end that, as with a
/// portal, so then the system ends us, and home has everything again.
const HANGS: libc::c_uint = 30;

/// 0: it may stand still.
fn end_if_it_hangs(seconds: libc::c_uint) {
    // SAFETY: it only sets the one alarm of this process, which nobody else uses.
    unsafe { libc::alarm(seconds) };
}

/// Where a strip lies.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Place {
    edge: Edge,
    /// On the whole desktop.
    rect: ScreenRect,
    /// The name of its screen, and where that is.
    output: u32,
    screen: ScreenRect,
}

struct Strip {
    id: u32,
    place: Place,
    surface: WlSurface,
    layer: ZwlrLayerSurfaceV1,
    view: WpViewport,
    /// As the desktop said it last.
    told: (u32, u32),
    /// No screen shows it, so what comes then is not for us.
    is_hidden: bool,
    since: Instant,
}

impl Strip {
    /// Along its edge.
    fn lie(&self) {
        let Place { rect, screen, .. } = self.place;
        let (dx, dy) = (rect.x.abs_diff(screen.x), rect.y.abs_diff(screen.y));
        let (dx, dy) = (dx.cast_signed(), dy.cast_signed());
        let (anchor, top, left) = match self.place.edge {
            Edge::Left => (Anchor::Left | Anchor::Top, dy, 0),
            Edge::Right => (Anchor::Right | Anchor::Top, dy, 0),
            Edge::Top => (Anchor::Top | Anchor::Left, 0, dx),
            Edge::Bottom => (Anchor::Bottom | Anchor::Left, 0, dx),
        };
        self.layer.set_anchor(anchor);
        self.layer.set_margin(top, 0, 0, left);
        self.layer.set_size(rect.width, rect.height);
    }

    /// Over its whole screen.
    fn grow(&self) {
        self.layer.set_anchor(Anchor::all());
        self.layer.set_margin(0, 0, 0, 0);
        self.layer.set_size(0, 0);
        self.surface.commit();
    }

    fn end(self) {
        self.layer.destroy();
        self.view.destroy();
        self.surface.destroy();
    }
}

/// Where the pointer is, while it is on one of our surfaces.
struct Inside {
    strip: u32,
    serial: u32,
    at: (f64, f64),
}

/// What is ours, or was asked for.
struct Taken {
    strip: u32,
    /// Else it is only the keyboard, for a push that needs a key: see [`Strips::take_keys`].
    has_crossed: bool,
    lock: Option<ZwpLockedPointerV1>,
    is_locked: bool,
    inhibitor: Option<ZwpKeyboardShortcutsInhibitorV1>,
    has_keys: bool,
    /// It was here before the crossing, and has not left since.
    is_kept: bool,
    /// The modifiers that were held when it came. labwc does not say them for a virtual keyboard.
    held: u32,
    /// It lies over the whole screen.
    grown: bool,
    /// Until when the keyboard must be here, or after it the lock.
    until: Instant,
}

/// What a `sync` is for: all before it is done.
enum Done {
    /// The first question for the lock.
    Lock,
    /// The keyboard went back for a moment.
    Keys,
    GiveBack,
    /// What came to a strip was given on.
    Given,
    /// A strip got the keyboard and had not asked.
    NotAsked,
    Unlocked,
}

/// What the desktop has, and what it told.
struct Desk {
    conn: Connection,
    qh: QueueHandle<Self>,
    is_synced: bool,
    screens: Screens,
    seat: Option<WlSeat>,
    compositor: Option<WlCompositor>,
    shm: Option<WlShm>,
    viewporter: Option<WpViewporter>,
    layers: Option<ZwlrLayerShellV1>,
    constraints: Option<ZwpPointerConstraintsV1>,
    relatives: Option<ZwpRelativePointerManagerV1>,
    /// Not on labwc.
    inhibits: Option<ZwpKeyboardShortcutsInhibitManagerV1>,
    shapes: Option<WpCursorShapeManagerV1>,
    /// Not on KDE.
    hands: Option<ZwlrVirtualPointerManagerV1>,
    /// Gives a click on a strip to the program under it. Made for the first one.
    hand: Option<ZwlrVirtualPointerV1>,
    /// Until when the strips let the pointer through.
    open: Option<Instant>,
    /// The buttons that were pressed on a strip and wait to be given on.
    pressed: Vec<u32>,
    pressed_at: u32,
    /// Where the pointer was when the first of them was pressed.
    pressed_from: (f64, f64),
    /// Where the pointer was put after that, until it is known how far the mouse had gone by then. The number is
    /// the time of what put it there.
    put_to: Option<(u32, (f64, f64))>,
    /// The buttons that were given on and that the mouse has not let go here.
    given: Vec<u32>,
    /// Whether it is unknown yet what came of that: the pointer leaves the strip, or they come back.
    is_given: bool,
    /// The times of what was given on. They are 1 ms before those of the mouse, whose times never go back. So if it comes
    /// here again, it is known.
    ours: Vec<u32>,
    /// The desktop does not look again under a pointer that rests, so what was given on was lost. From then on all strips go
    /// for that. While a button is held they must not, as then the desktop tells nobody when it is let go. So all that the
    /// buttons did is given on at once when the last one is up.
    is_sticky: bool,
    /// The desktop has looked again, so it always does.
    looks_again: bool,
    /// So many answers are still to come, whether the desktop has looked. Until that is known, what the buttons did on the
    /// strip is kept, and the wheel.
    asked: u32,
    kept: Vec<(u32, ButtonState)>,
    /// The buttons that are down on the strip, also those that were pressed for the other computer.
    down: Vec<u32>,
    turned: Vec<[(f64, i32); 2]>,
    pointer: Option<(WlPointer, ZwpRelativePointerV1)>,
    keyboard: Option<WlKeyboard>,
    /// One see-through pixel, for all strips.
    pixel: Option<WlBuffer>,
    edges: Vec<Edge>,
    needs_key: bool,
    strips: Vec<Strip>,
    ids: u32,
    /// The screens or the edges have changed.
    stale: bool,
    inside: Option<Inside>,
    /// The pointer has touched the edge, and nobody has said yet that this is over.
    is_pushing: bool,
    taken: Option<Taken>,
    /// The strip that has the keyboard, whatever we asked for.
    focus: Option<u32>,
    /// A strip was put back under the pointer, which rests there. To enter it is no touch.
    is_put_back: bool,
    /// The same after an unlock: where, until the new strip there is shown.
    unlocked_at: Option<Place>,
    /// The keyboard was taken for a push, and none came of it. A hand that pushes on without the key gets it for so long.
    rests: Option<Instant>,
    /// The last crossing brought no keyboard: another program has it for itself, such as an open menu.
    is_refused: bool,
    /// All was given back. Until when the desktop must have done it.
    back: Option<Instant>,
    /// Of the pointer, until its `frame`: the distance and the clicks of both axes.
    wheel: [(f64, i32); 2],
    turned_at: u32,
    ready: VecDeque<Told>,
}

pub struct Strips {
    conn: Connection,
    socket: AsyncFd<UnixStream>,
    queue: EventQueue<Desk>,
    desk: Desk,
}

/// The bit of a key as in the usual keymaps, or 0.
fn modifier(code: u32) -> u32 {
    let code = u16::try_from(code).ok();
    code.and_then(|code| plain().get(&code).copied())
        .map_or(0, |(bit, _)| bit)
}

/// Only a motion makes the desktop look what is under the pointer now.
fn look(hand: &ZwlrVirtualPointerV1, time: u32) {
    hand.motion(time, 0.0, 0.0);
    hand.frame();
}

fn go(hand: &ZwlrVirtualPointerV1, time: u32, dx: f64, dy: f64) {
    if (dx, dy) != (0.0, 0.0) {
        hand.motion(time, dx, dy);
        hand.frame();
    }
}

fn is_synced(desk: &mut Desk) -> &mut bool {
    &mut desk.is_synced
}

impl Strips {
    pub async fn open() -> Result<Self, String> {
        Self::on(Connection::connect_to_env().map_err(text)?).await
    }

    async fn on(conn: Connection) -> Result<Self, String> {
        let socket = socket_of(&conn)?;
        let mut queue = conn.new_event_queue();
        let mut desk = Desk::new(conn.clone(), queue.handle());
        conn.display().get_registry(&desk.qh, ());
        let start = async {
            // What there is; the pointer, the keyboard and the places of the screens.
            for _ in 0..2 {
                sync(&conn, &socket, &mut queue, &mut desk, is_synced).await?;
            }
            Ok::<_, String>(())
        };
        timeout(ANSWER, start)
            .await
            .map_err(|_| "the desktop does not answer")??;
        if let Some(what) = desk.lacks() {
            return Err(format!("this desktop has no {what}"));
        }
        Ok(Self {
            conn,
            socket,
            queue,
            desk,
        })
    }

    /// `needs_key`: one has to be held to cross. See [`Self::take_keys`].
    pub fn watch(&mut self, edges: Vec<Edge>, needs_key: bool) {
        self.desk.needs_key = needs_key;
        if edges != self.desk.edges {
            (self.desk.edges, self.desk.stale) = (edges, true);
        }
    }

    /// The edge where the pointer is, and its pixel there.
    fn at(&self) -> Option<(Edge, i32, i32)> {
        let inside = self.desk.inside.as_ref()?;
        let Place { rect, edge, .. } = self.desk.strip(inside.strip)?.place;
        let (x, y) = (inside.at.0.floor() as i32, inside.at.1.floor() as i32);
        Some((edge, rect.x.saturating_add(x), rect.y.saturating_add(y)))
    }

    /// Where along the edge the pointer is, as in [`position`].
    pub fn place(&self) -> Option<f64> {
        let (edge, x, y) = self.at()?;
        Some(position(desktop(&self.desk.screens.rects()), edge, x, y))
    }

    pub fn in_corner(&self) -> bool {
        let screens = self.desk.screens.rects();
        self.at()
            .is_some_and(|(edge, x, y)| in_top_corner(&screens, edge, x.into(), y.into()))
    }

    /// Whether what is injected now would come to us.
    pub fn is_away(&self) -> bool {
        self.desk.taken.is_some() || self.desk.back.is_some()
    }

    /// Whether the last crossing ended because the desktop did not give the keyboard.
    pub fn is_refused(&self) -> bool {
        self.desk.is_refused
    }

    /// Only who has the keyboard is told which keys are held. So where one is needed to cross, the keyboard comes here at
    /// the touch already, and what is typed there goes nowhere.
    pub fn take_keys(&mut self) {
        self.desk.take_keys();
        // As in `release`.
        let _ = flush(&self.conn);
    }

    /// The push has crossed: everything is for the other computer now. `false`: the pointer is not at the edge any more.
    pub fn cross(&mut self) -> bool {
        self.desk.cross() && flush(&self.conn).is_ok()
    }

    /// The push is over, or the pointer comes home, to where it left. (A hint of the lock could say another place, but sway
    /// does not follow it for a strip, and labwc puts the pointer at the other end of the screen.)
    pub fn release(&mut self) {
        self.desk.give_back();
        // If it is not all out, `next` goes on.
        let _ = flush(&self.conn);
    }

    /// Can be dropped at any time. `Err`: it has ended.
    pub async fn next(&mut self) -> Result<Told, String> {
        if self.desk.taken.is_some() {
            // Twice a second at least, as then the other computer is asked whether it is there.
            end_if_it_hangs(HANGS);
        }
        loop {
            if let Some(told) = self.desk.ready.pop_front() {
                return Ok(told);
            }
            if self.desk.stale && !self.is_away() {
                self.desk.arrange();
                continue;
            }
            // The desktop leaves the pointer where a button is held, so what is pressed until then has to go together.
            if !self.desk.is_given {
                self.desk.give_pressed();
            }
            flush(&self.conn)?;
            let limit = self.desk.back.or(self.desk.limit());
            let open = self.desk.open;
            // The limit comes last: if we stood still ourselves, the answer may be there already.
            tokio::select! {
                biased;
                done = step(&self.conn, &self.socket, &mut self.queue, &mut self.desk) => done?,
                () = wait_deadline(limit) => {
                    if self.desk.back.is_some() {
                        // The caller drops this connection, which gives all of it back, and makes a new one.
                        return Ok(Told::Anew);
                    }
                    self.desk.waited();
                }
                () = wait_deadline(open) => self.desk.close(),
            }
        }
    }
}

impl Drop for Strips {
    fn drop(&mut self) {
        end_if_it_hangs(0);
    }
}

impl Desk {
    fn new(conn: Connection, qh: QueueHandle<Self>) -> Self {
        Self {
            conn,
            qh,
            is_synced: false,
            screens: Screens::default(),
            seat: None,
            compositor: None,
            shm: None,
            viewporter: None,
            layers: None,
            constraints: None,
            relatives: None,
            inhibits: None,
            shapes: None,
            hands: None,
            hand: None,
            open: None,
            pressed: Vec::new(),
            pressed_at: 0,
            pressed_from: (0.0, 0.0),
            put_to: None,
            given: Vec::new(),
            is_given: false,
            ours: Vec::new(),
            is_sticky: false,
            looks_again: false,
            asked: 0,
            kept: Vec::new(),
            down: Vec::new(),
            turned: Vec::new(),
            pointer: None,
            keyboard: None,
            pixel: None,
            edges: Vec::new(),
            needs_key: false,
            strips: Vec::new(),
            ids: 0,
            stale: false,
            inside: None,
            is_pushing: false,
            taken: None,
            focus: None,
            is_put_back: false,
            unlocked_at: None,
            rests: None,
            is_refused: false,
            back: None,
            wheel: [(0.0, 0); 2],
            turned_at: 0,
            ready: VecDeque::new(),
        }
    }

    /// What this takes, and the desktop does not have.
    fn lacks(&self) -> Option<&'static str> {
        let needs = [
            ("zwlr_layer_shell_v1", self.layers.is_some()),
            ("zwp_pointer_constraints_v1", self.constraints.is_some()),
            ("zwp_relative_pointer_manager_v1", self.relatives.is_some()),
            ("wp_viewporter", self.viewporter.is_some()),
            ("wl_seat", self.seat.is_some()),
            ("wl_compositor", self.compositor.is_some()),
            ("wl_shm", self.shm.is_some()),
            ("zxdg_output_manager_v1", self.screens.are_told()),
        ];
        let lacks = needs.into_iter().find(|(_, is_there)| !is_there);
        lacks.map(|(name, _)| name)
    }

    fn strip(&self, id: u32) -> Option<&Strip> {
        self.strips.iter().find(|s| s.id == id)
    }

    /// Strips where the desktop ends now. Those that lie right stay.
    fn arrange(&mut self) {
        self.stale = false;
        let screens = self.screens.rects();
        let mut wanted = Vec::new();
        for &edge in &self.edges {
            for rect in outer_edges(&screens, edge) {
                let has = |s: &ScreenRect| {
                    (0..i64::from(s.width)).contains(&(i64::from(rect.x) - i64::from(s.x)))
                        && (0..i64::from(s.height)).contains(&(i64::from(rect.y) - i64::from(s.y)))
                };
                let output = self.screens.outputs.iter().find(|o| has(&o.screen));
                wanted.extend(output.map(|o| Place {
                    edge,
                    rect,
                    output: o.name,
                    screen: o.screen,
                }));
            }
        }
        let gone: Vec<Strip> = self
            .strips
            .extract_if(.., |s| !wanted.contains(&s.place))
            .collect();
        for strip in gone {
            self.end(strip);
        }
        for place in wanted {
            if self.strips.iter().all(|s| s.place != place)
                && let Err(e) = self.add(place)
            {
                log::warn!("kvm: no strip at the edge: {e}");
            }
        }
    }

    fn add(&mut self, place: Place) -> Result<(), String> {
        let (Some(compositor), Some(layers), Some(viewporter), Some(shm)) =
            (&self.compositor, &self.layers, &self.viewporter, &self.shm)
        else {
            return Err("the desktop took something away".into());
        };
        if self.pixel.is_none() {
            let clear = in_memory("\0\0\0\0").map_err(text)?;
            let pool = shm.create_pool(clear.as_fd(), 4, &self.qh, ());
            let format = wl_shm::Format::Argb8888;
            self.pixel = Some(pool.create_buffer(0, 1, 1, 4, format, &self.qh, ()));
            pool.destroy();
        }
        let outputs = &self.screens.outputs;
        let output = outputs.iter().find(|o| o.name == place.output);
        let output = output.map(|o| &o.output);
        self.ids += 1;
        let id = self.ids;
        let surface = compositor.create_surface(&self.qh, ());
        let name = "weave".to_owned();
        let layer = layers.get_layer_surface(&surface, output, Layer::Overlay, name, &self.qh, id);
        let view = viewporter.get_viewport(&surface, &self.qh, ());
        let strip = Strip {
            id,
            place,
            surface,
            layer,
            view,
            told: (0, 0),
            is_hidden: false,
            since: Instant::now(),
        };
        if self.open.is_some() {
            let nothing = compositor.create_region(&self.qh, ());
            strip.surface.set_input_region(Some(&nothing));
            nothing.destroy();
        }
        strip.lie();
        // Also where a panel lies.
        strip.layer.set_exclusive_zone(-1);
        strip
            .layer
            .set_keyboard_interactivity(KeyboardInteractivity::None);
        strip.surface.commit();
        self.strips.push(strip);
        log::debug!("kvm: a strip at the {} edge", place.edge.name());
        Ok(())
    }

    fn end(&mut self, strip: Strip) {
        self.forget(strip.id);
        self.focus = self.focus.filter(|id| *id != strip.id);
        strip.end();
    }

    /// All was given back, and the desktop has worked it off. But KWin 5.27 leaves the keyboard to a strip until that is gone,
    /// and niri for a moment.
    fn is_home(&mut self) {
        if self.renew() {
            self.conn.display().sync(&self.qh, Done::GiveBack);
            return;
        }
        self.back = None;
        self.ready.push_back(Told::Home);
    }

    /// Another strip instead of the one with the keyboard, if one has it.
    fn renew(&mut self) -> bool {
        let id = self.focus.take();
        let Some(at) = self.strips.iter().position(|s| Some(s.id) == id) else {
            return false;
        };
        let strip = self.strips.swap_remove(at);
        self.is_put_back = self.inside.as_ref().is_some_and(|i| i.strip == strip.id);
        self.end(strip);
        self.stale = true;
        true
    }

    /// Hyprland gives the keyboard to what lies under the pointer then, and if that is a strip, to nobody until the mouse
    /// moves. When the strip goes, it looks again, and a new one takes nothing away.
    fn unlocked(&mut self) {
        let strip = self.inside.as_ref().and_then(|i| self.strip(i.strip));
        // After a second one at once the pointer was on a strip that is gone already.
        if let Some(place) = strip.map(|s| s.place) {
            (self.is_put_back, self.unlocked_at) = (true, Some(place));
        }
        // Else a click goes through them now, and `close` brings them back.
        self.stale |= self.open.is_none();
        for strip in std::mem::take(&mut self.strips) {
            self.end(strip);
        }
    }

    /// One pixel along the edge, and back. Hyprland 0.56 says only then that the pointer is on the new strip, and a push
    /// straight outward does not move it.
    fn nudge(&mut self, edge: Edge) {
        let (x, y) = match edge {
            Edge::Left | Edge::Right => (0.0, 1.0),
            Edge::Top | Edge::Bottom => (1.0, 0.0),
        };
        if let Some(hand) = self.hand() {
            for way in [1.0, -1.0] {
                hand.motion(0, x * way, y * way);
                hand.frame();
            }
        }
    }

    /// KWin 5.27 gives the keyboard to a strip that is clicked, and to one that had it before a lock. Then no program gets
    /// what is typed. A desktop that gives it to each new strip keeps it so, as else this would never end.
    fn not_asked(&mut self) {
        let is_clicked = self.open.is_some();
        let is_it = |s: &Strip| is_clicked || s.since.elapsed() > OPEN;
        let strip = self.focus.and_then(|id| self.strip(id));
        if self.taken.is_none() && self.back.is_none() && strip.is_some_and(is_it) {
            self.renew();
        }
    }

    /// The pointer cannot be on this one any more.
    fn forget(&mut self, strip: u32) {
        if self.inside.as_ref().is_some_and(|i| i.strip == strip) {
            self.left();
        }
        if self.taken.as_ref().is_some_and(|t| t.strip == strip) {
            self.lost();
        }
    }

    /// The pointer is not on a surface of ours any more.
    fn left(&mut self) {
        // The first button has let the pointer go. The others may be up again, which was told to the program. So they are
        // let go at once, or they would stay pressed.
        for button in self.pressed.clone() {
            self.give_button(self.pressed_at, button, ButtonState::Released);
        }
        self.has_followed();
        if !self.looks_again {
            self.let_go(self.pressed_at);
        }
        self.given.clear();
        self.kept.clear();
        self.down.clear();
        self.turned.clear();
        self.is_given = false;
        self.inside = None;
        self.over();
    }

    fn over(&mut self) {
        if self.taken.is_some() {
            self.lost();
        } else if std::mem::take(&mut self.is_pushing) {
            self.ready.push_back(Told::Lost);
        }
    }

    /// labwc says this first at a lock. The pointer and the keyboard leave the strip only once the lock screen is there.
    fn shown(&mut self, surface: &WlSurface, output: &WlOutput, is_shown: bool) {
        let mut outputs = self.screens.outputs.iter();
        let name = outputs.find(|o| o.output == *output).map(|o| o.name);
        // Another screen at the same place shows it, too. That one does not count.
        let is_it = |s: &&mut Strip| s.surface == *surface && Some(s.place.output) == name;
        let Some(strip) = self.strips.iter_mut().find(is_it) else {
            return;
        };
        strip.is_hidden = !is_shown;
        let (id, place) = (strip.id, strip.place);
        // Another edge may be shown first, and along that one the pointer would leave its own.
        if is_shown && self.unlocked_at.take_if(|at| *at == place).is_some() {
            self.nudge(place.edge);
        }
        if !is_shown && self.inside.as_ref().is_some_and(|i| i.strip == id) {
            self.over();
        }
    }

    /// The desktop took something back, so it gets all of it.
    fn lost(&mut self) {
        self.give_back();
        self.ready.push_back(Told::Lost);
    }

    fn touched(&mut self) {
        if self.is_pushing || self.taken.is_some() || self.back.is_some() {
            return;
        }
        let strip = self.inside.as_ref().and_then(|i| self.strip(i.strip));
        if let Some(edge) = strip.filter(|s| !s.is_hidden).map(|s| s.place.edge) {
            self.is_pushing = true;
            self.ready.push_back(Told::Begin(edge));
        }
    }

    fn take_keys(&mut self) {
        let strip = self.inside.as_ref().and_then(|i| self.strip(i.strip));
        let Some(strip) = strip.filter(|_| self.taken.is_none() && self.back.is_none()) else {
            return;
        };
        let exclusive = KeyboardInteractivity::Exclusive;
        strip.layer.set_keyboard_interactivity(exclusive);
        strip.surface.commit();
        self.taken = Some(Taken {
            strip: strip.id,
            has_crossed: false,
            lock: None,
            is_locked: false,
            inhibitor: None,
            has_keys: false,
            is_kept: false,
            held: 0,
            grown: false,
            until: Instant::now() + LIMIT,
        });
    }

    /// First the lock, then the keyboard: labwc gives no lock to who has the keyboard, and sway only to such a one, so
    /// there [`Self::lock_again`] comes after it. A keyboard that is here already goes back for a moment.
    fn cross(&mut self) -> bool {
        let Some(inside) = self.inside.as_ref().filter(|_| self.is_pushing) else {
            return false;
        };
        let (Some(strip), Some(seat), Some((pointer, _))) =
            (self.strip(inside.strip), &self.seat, &self.pointer)
        else {
            return false;
        };
        if self.taken.is_some() {
            let none = KeyboardInteractivity::None;
            strip.layer.set_keyboard_interactivity(none);
            strip.surface.commit();
        }
        let lock = self.lock(strip);
        let inhibits = self.inhibits.as_ref();
        let inhibitor = inhibits.map(|i| i.inhibit_shortcuts(&strip.surface, seat, &self.qh, ()));
        // Else it stays to be seen at the edge.
        pointer.set_cursor(inside.serial, None, 0, 0);
        (self.is_pushing, self.is_refused) = (false, false);
        let before = self.taken.take().filter(|t| t.has_keys);
        self.take_keys();
        let Some(taken) = &mut self.taken else {
            return false;
        };
        if let Some(before) = before {
            (taken.is_kept, taken.held) = (true, before.held);
            self.conn.display().sync(&self.qh, Done::Keys);
        }
        (taken.has_crossed, taken.lock, taken.inhibitor) = (true, lock, inhibitor);
        true
    }

    fn lock_again(&mut self) {
        let is_open = |t: &&mut Taken| t.has_keys && !t.is_locked;
        let Some(taken) = self.taken.as_mut().filter(is_open) else {
            return;
        };
        taken.lock.take().inspect(ZwpLockedPointerV1::destroy);
        taken.until = Instant::now() + LOCK;
        let strip = taken.strip;
        let lock = self.strip(strip).and_then(|strip| self.lock(strip));
        if let Some(taken) = &mut self.taken {
            taken.lock = lock;
        }
    }

    /// niri looks at what was asked for only now and then. So it may not have seen the keyboard go and come, and says nothing.
    fn kept_keys(&mut self) {
        if let Some(taken) = self.taken.as_mut().filter(|t| t.is_kept && !t.has_keys) {
            (taken.has_keys, taken.until) = (true, Instant::now() + LOCK);
            self.is_done();
        }
    }

    fn lock(&self, strip: &Strip) -> Option<ZwpLockedPointerV1> {
        let (constraints, (pointer, _)) = (self.constraints.as_ref()?, self.pointer.as_ref()?);
        let always = Lifetime::Persistent;
        Some(constraints.lock_pointer(&strip.surface, pointer, None, always, &self.qh, ()))
    }

    /// Something has come.
    fn is_done(&self) {
        if self.taken.as_ref().is_some_and(|t| t.has_crossed) && self.limit().is_none() {
            log::debug!("kvm: the input is ours");
        }
    }

    /// Until when something must have come.
    fn limit(&self) -> Option<Instant> {
        let taken = self.taken.as_ref()?;
        let is_ours = taken.is_locked || taken.grown || !taken.has_crossed;
        let is_done = taken.has_keys && is_ours;
        (!is_done).then_some(taken.until)
    }

    /// The limit is over.
    fn waited(&mut self) {
        let Some(taken) = &mut self.taken else {
            return;
        };
        if taken.has_keys {
            // The pointer moves on it, unseen, and no program here gets anything.
            log::debug!("kvm: no lock, so the strip grows");
            taken.grown = true;
            let strip = taken.strip;
            if let Some(strip) = self.strip(strip) {
                strip.grow();
            }
            self.is_done();
        } else {
            log::debug!("kvm: the desktop does not give the keyboard");
            self.is_refused = true;
            self.lost();
        }
    }

    fn give_back(&mut self) {
        self.is_pushing = false;
        self.ready.retain(Told::stays);
        let Some(taken) = self.taken.take() else {
            return;
        };
        end_if_it_hangs(0);
        self.rests = (!taken.has_crossed).then(|| Instant::now() + PUSH_GAP);
        let strip = self.strip(taken.strip);
        taken.lock.inspect(ZwpLockedPointerV1::destroy);
        taken
            .inhibitor
            .inspect(ZwpKeyboardShortcutsInhibitorV1::destroy);
        if let (Some(inside), Some(shapes), Some((pointer, _))) =
            (&self.inside, &self.shapes, &self.pointer)
            && taken.has_crossed
        {
            // It still lies in the strip, where no program shows it.
            let device = shapes.get_pointer(pointer, &self.qh, ());
            device.set_shape(inside.serial, Shape::Default);
            device.destroy();
        }
        if let Some(strip) = strip {
            if taken.grown {
                strip.lie();
            }
            strip
                .layer
                .set_keyboard_interactivity(KeyboardInteractivity::None);
            strip.surface.commit();
        }
        self.conn.display().sync(&self.qh, Done::GiveBack);
        self.back = Some(Instant::now() + LIMIT);
    }

    /// Input of a push, or for the other computer.
    fn input(&mut self, input: Input) {
        if self.is_pushing || self.taken.is_some() {
            self.ready.push_back(Told::Input(input));
        }
    }

    /// The pointer goes through all strips to the programs under them, for a while: in a corner one lies over the other. `None`: nothing here can give on what came
    /// to the strip. The next click gets there by itself then.
    fn let_through(&mut self) -> Option<&ZwlrVirtualPointerV1> {
        // What was on its way when the strips went is for the same program.
        let is_through = self.is_sticky && self.open.is_some() && self.inside.is_none();
        if !is_through {
            let id = self.inside.as_ref()?.strip;
            self.strip(id).filter(|s| !s.is_hidden)?;
        }
        if self.is_sticky {
            if !self.down.is_empty() {
                return None;
            }
            for strip in std::mem::take(&mut self.strips) {
                self.end(strip);
            }
        } else {
            let nothing = self.compositor.as_ref()?.create_region(&self.qh, ());
            for strip in &self.strips {
                strip.surface.set_input_region(Some(&nothing));
                strip.surface.commit();
            }
            nothing.destroy();
        }
        self.open = Some(Instant::now() + OPEN);
        self.hand()
    }

    fn hand(&mut self) -> Option<&ZwlrVirtualPointerV1> {
        if self.hand.is_none() {
            let hands = self.hands.as_ref();
            self.hand = hands.map(|h| h.create_virtual_pointer(self.seat.as_ref(), &self.qh, ()));
        }
        self.hand.as_ref()
    }

    fn close(&mut self) {
        self.open = None;
        // What was given on before the last has come here by now, or never will.
        self.ours.truncate(1);
        // Where all have gone, new ones come. The pointer gets into one also if it rests there, so a push is seen.
        self.stale = true;
        for strip in &self.strips {
            strip.surface.set_input_region(None);
            strip.surface.commit();
        }
    }

    /// So few are ever on their way at once.
    fn remember(&mut self, ours: u32) {
        self.ours.truncate(7);
        self.ours.insert(0, ours);
    }

    /// Asks whether the desktop looks again, until that is known.
    fn ask(&mut self) -> bool {
        let is_unknown = !self.is_sticky && !self.looks_again;
        if is_unknown {
            self.asked += 1;
            self.conn.display().sync(&self.qh, Done::Given);
        }
        is_unknown
    }

    /// The desktop has worked off what was given on. If it had looked, the pointer would have left the strip before that.
    fn answered(&mut self) {
        self.asked -= 1;
        if self.asked > 0 {
            return;
        }
        // Where another button is held, the wheel is lost.
        let turned = std::mem::take(&mut self.turned);
        let is_lost = self.is_given || !turned.is_empty();
        if self.looks_again || self.is_explained() || !is_lost {
            return;
        }
        self.is_given = false;
        let strip = self.inside.as_ref().and_then(|i| self.strip(i.strip));
        if !self.is_resting() || strip.is_none_or(|s| s.is_hidden) {
            // Else the next answer would give this old click.
            self.kept.clear();
            return;
        }
        log::debug!("kvm: the desktop does not look again, so the strips go for each click");
        self.is_sticky = true;
        // What the mouse went is in the place that is known here, so `give_kept` goes that way.
        self.put_to = None;
        if self.down.is_empty() {
            self.give_kept(self.pressed_at);
            for turned in turned {
                self.give_wheel(turned);
            }
        }
    }

    /// A button that we have not let go before we gave something on holds the pointer in the strip on every desktop.
    fn is_explained(&self) -> bool {
        self.down.iter().any(|down| !self.given.contains(down))
    }

    fn keep(&mut self, button: u32, state: ButtonState) {
        let is_down = self.down.contains(&button);
        let is_kept = if state == ButtonState::Pressed {
            if self.asked == 0 && self.down.is_empty() {
                self.kept.clear();
            }
            if !is_down {
                self.down.push(button);
            }
            self.is_resting() && self.kept.len() < KEPT
        } else {
            self.down.retain(|down| *down != button);
            let last = self.kept.iter().rfind(|(kept, _)| *kept == button);
            is_down && last.is_some_and(|(_, state)| *state == ButtonState::Pressed)
        };
        if is_kept && !self.looks_again {
            if self.kept.is_empty() {
                self.pressed_from = self.pointer_at();
            }
            self.kept.push((button, state));
        }
    }

    /// The first try, before it was known that it is lost, still holds these.
    fn let_go(&mut self, time: u32) {
        if let Some(hand) = &self.hand {
            for button in std::mem::take(&mut self.given) {
                hand.button(time, button, ButtonState::Released);
                hand.frame();
            }
        }
    }

    /// All buttons are up. What is dragged begins where it was pressed, and goes in one jump to where the pointer is now.
    fn give_kept(&mut self, time: u32) {
        let kept = std::mem::take(&mut self.kept);
        let (from, to) = (self.pressed_from, self.pointer_at());
        let (dx, dy) = (to.0 - from.0, to.1 - from.1);
        self.let_go(time);
        if let Some((last, others)) = kept.split_last()
            && self.is_resting()
            && let Some(hand) = self.let_through()
        {
            let give = |(button, state)| {
                hand.button(time, button, state);
                hand.frame();
            };
            look(hand, time);
            go(hand, time, -dx, -dy);
            others.iter().copied().for_each(give);
            go(hand, time, dx, dy);
            give(*last);
        }
    }

    /// Whether the pointer only rests at the edge: what it does is for the program there.
    fn is_resting(&self) -> bool {
        // A push that ended before it crossed was never away, so while the desktop works that off, it is the same.
        (self.back.is_none() || self.rests.is_some())
            && self.taken.as_ref().is_none_or(|t| !t.has_crossed)
    }

    /// On the strip, also beyond it while a button is held.
    fn pointer_at(&self) -> (f64, f64) {
        self.inside.as_ref().map_or(self.pressed_from, |i| i.at)
    }

    /// A button on the strip. The program gets the press from us and the release from the mouse itself, so what is dragged
    /// from the edge goes on.
    fn give_button(&mut self, time: u32, button: u32, state: ButtonState) {
        self.keep(button, state);
        if self.is_sticky {
            if self.down.is_empty() {
                self.give_kept(time);
            }
            return;
        }
        if state == ButtonState::Pressed {
            if self.is_resting() {
                if self.pressed.is_empty() {
                    self.pressed_from = self.pointer_at();
                }
                self.pressed.push(button);
                self.pressed_at = time;
            }
            return;
        }
        if self.pressed.contains(&button) {
            self.give_pressed();
        }
        if self.given.contains(&button) {
            self.follow();
        }
        // It was let go before the desktop heard of us, so nobody else would let it go in the program.
        if let Some(at) = self.given.iter().position(|given| *given == button)
            && let Some(hand) = &self.hand
        {
            hand.button(time, button, ButtonState::Released);
            hand.frame();
            self.given.swap_remove(at);
        }
    }

    /// Only what put the pointer there tells that. Something older or a turn of the wheel may be on its way, too.
    fn came_back(&mut self, time: u32) {
        if self.put_to.is_some_and(|(ours, _)| ours == time) {
            self.has_followed();
        }
    }

    /// The desktop has heard of us: what comes from now on is no part of that way.
    fn has_followed(&mut self) {
        self.follow();
        self.put_to = None;
    }

    /// A place on the strip, as the desktop takes it by name. Only with one screen: where there are more, the user may have tied
    /// each pointer to one of them, also ours, and then the name means another place.
    fn on_the_screen(&self, at: (f64, f64)) -> Option<(u32, u32, ScreenRect)> {
        let [all] = self.screens.rects()[..] else {
            return None;
        };
        let strip = self.strip(self.inside.as_ref()?.strip)?.place.rect;
        let part = |start: i32, screen: i32, at: f64| {
            ((f64::from(start - screen) + at) * f64::from(PART)).round() as u32
        };
        Some((part(strip.x, all.x, at.0), part(strip.y, all.y, at.1), all))
    }

    /// What the mouse went before the desktop heard of us came to the strip. The pointer goes that way now.
    fn follow(&mut self) {
        if let (Some((_, put_to)), Some(inside), Some(hand), Some(ours)) = (
            &mut self.put_to,
            &self.inside,
            &self.hand,
            self.ours.first(),
        ) {
            let (dx, dy) = (inside.at.0 - put_to.0, inside.at.1 - put_to.1);
            go(hand, *ours, dx, dy);
            *put_to = inside.at;
        }
    }

    fn give_pressed(&mut self) {
        let pressed = std::mem::take(&mut self.pressed);
        if pressed.is_empty() {
            return;
        }
        let ours = self.pressed_at.wrapping_sub(1);
        let (from, to) = (self.pressed_from, self.pointer_at());
        let (dx, dy) = (to.0 - from.0, to.1 - from.1);
        let place = self.on_the_screen(from);
        // What was given on last has let the pointer go already, so the program would hear one release more. A list that is
        // open there may close by that.
        let is_free = self.is_given && self.down.is_empty();
        // It may have crossed since.
        if self.is_resting()
            && let Some(hand) = self.let_through()
        {
            // So all are let go before.
            for button in pressed.iter().filter(|_| !is_free) {
                hand.button(ours, *button, ButtonState::Released);
                hand.frame();
            }
            // The mouse may have gone on since, and goes on until the desktop hears of this. But what is dragged lies where it
            // was pressed. So this names the place, not the way there. It also makes the desktop look, as `look` does.
            if let Some((x, y, all)) = place {
                hand.motion_absolute(ours, x, y, all.width * PART, all.height * PART);
                hand.frame();
            } else {
                look(hand, ours);
                go(hand, ours, -dx, -dy);
            }
            for button in &pressed {
                hand.button(ours, *button, ButtonState::Pressed);
                hand.frame();
            }
            go(hand, ours, dx, dy);
            // The way there keeps what the mouse went meanwhile.
            self.put_to = place.map(|_| (ours, to));
            self.remember(ours);
            self.given.extend(pressed);
            self.is_given = true;
            self.ask();
        }
    }

    fn give_wheel(&mut self, turned: [(f64, i32); 2]) {
        // As in `keep`: a click from before is over.
        if self.asked == 0 && self.down.is_empty() {
            self.kept.clear();
        }
        let ours = self.turned_at.wrapping_sub(1);
        if turned != [(0.0, 0); 2]
            && self.is_resting()
            && let Some(hand) = self.let_through()
        {
            look(hand, ours);
            let axes = [Axis::VerticalScroll, Axis::HorizontalScroll];
            for (axis, (value, clicks)) in axes.into_iter().zip(turned) {
                if (value, clicks) != (0.0, 0) {
                    let whole = clicks != 0 && clicks % 120 == 0;
                    scroll(hand, ours, axis, value, whole.then_some(clicks / 120));
                    hand.frame();
                }
            }
            self.remember(ours);
            if self.ask() {
                self.turned.push(turned);
            }
        }
    }

    fn moved(&mut self, dx: f64, dy: f64) {
        // Where the pointer still lies in the strip, nothing enters it.
        let strip = self.inside.as_ref().and_then(|i| self.strip(i.strip));
        // What is dragged on a sticky desktop stays in it, too, and is no push.
        let is_dragged = self.is_sticky && !self.kept.is_empty();
        if strip.is_some_and(|s| outward(s.place.edge, dx, dy) > 0.0)
            && !is_dragged
            && self.rests <= Some(Instant::now())
        {
            self.touched();
        }
        // Before that it is not known whether the key is held, and without it the push would end.
        if self.needs_key && self.taken.as_ref().is_none_or(|t| !t.has_keys) {
            return;
        }
        self.input(Input::Motion { dx, dy });
    }

    fn on_pointer(&mut self, event: wl_pointer::Event) {
        use wl_pointer::Event as E;
        match event {
            E::Enter {
                serial,
                surface,
                surface_x,
                surface_y,
            } => {
                let Some(strip) = self.strips.iter().find(|s| s.surface == surface) else {
                    return;
                };
                // As with `is_put_back`. In a corner two new ones come under the pointer, one after the other.
                let is_new = self.is_sticky && strip.since.elapsed() < OPEN;
                self.inside = Some(Inside {
                    strip: strip.id,
                    serial,
                    at: (surface_x, surface_y),
                });
                // With a button held it does not get in.
                self.kept.clear();
                self.down.clear();
                if !std::mem::take(&mut self.is_put_back) && !is_new {
                    self.touched();
                }
            }
            E::Motion {
                time,
                surface_x,
                surface_y,
            } => {
                // Not every desktop tells that we let go a button, and then this comes first.
                self.came_back(time);
                if let Some(inside) = &mut self.inside {
                    inside.at = (surface_x, surface_y);
                }
            }
            E::Leave { .. } => {
                // While a button is held the pointer does not leave by itself.
                self.looks_again |= self.asked > 0 && !self.given.is_empty();
                self.left();
            }
            E::Button {
                time,
                button,
                state: WEnum::Value(state),
                ..
            } => {
                let pressed = state == ButtonState::Pressed;
                self.came_back(time);
                if self.ours.contains(&time) {
                    // Another one was pressed here before the desktop heard of us, so it came back. Now both can go. If there
                    // is no other, `answered` sees to it.
                    if pressed && (self.asked == 0 || self.is_explained()) {
                        self.is_given = false;
                        if let Some(at) = self.given.iter().position(|given| *given == button) {
                            self.given.swap_remove(at);
                            if !self.pressed.is_empty() {
                                self.pressed.insert(0, button);
                            }
                        }
                    }
                    return;
                }
                self.give_button(time, button, state);
                if let Some(input) = Input::button(button, pressed) {
                    self.input(input);
                }
            }
            E::Axis {
                time,
                axis: WEnum::Value(axis),
                value,
            } => {
                self.wheel[usize::from(axis != Axis::VerticalScroll)].0 += value;
                self.turned_at = time;
            }
            E::AxisValue120 {
                axis: WEnum::Value(axis),
                value120,
            } => self.wheel[usize::from(axis != Axis::VerticalScroll)].1 += value120,
            // sway 1.7 has only whole clicks.
            E::AxisDiscrete {
                axis: WEnum::Value(axis),
                discrete,
            } => {
                let of_axis = usize::from(axis != Axis::VerticalScroll);
                self.wheel[of_axis].1 += discrete.saturating_mul(120);
            }
            E::Frame => {
                let turned = std::mem::take(&mut self.wheel);
                if !self.ours.contains(&self.turned_at) {
                    self.give_wheel(turned);
                }
                let axes = [ScrollAxis::Vertical, ScrollAxis::Horizontal];
                for (axis, (value, v120)) in axes.into_iter().zip(turned) {
                    // A wheel tells both.
                    self.input(Input::Event(match (v120, value) {
                        (0, 0.0) => continue,
                        (0, value) => EventKind::ScrollSmooth { axis, value },
                        (v120, _) => EventKind::Scroll { axis, v120 },
                    }));
                }
            }
            _ => {}
        }
    }

    fn on_keyboard(&mut self, event: wl_keyboard::Event) {
        use wl_keyboard::Event as E;
        match &event {
            E::Enter { surface, .. } => {
                let strip = self.strips.iter().find(|s| s.surface == *surface);
                self.focus = strip.map(|s| s.id);
                if self.focus.is_some() && self.taken.is_none() {
                    // The click that brought it comes before the answer, and opens the strips.
                    self.conn.display().sync(&self.qh, Done::NotAsked);
                }
            }
            E::Leave { .. } => self.focus = None,
            _ => {}
        }
        let Some(taken) = &mut self.taken else {
            return;
        };
        match event {
            E::Enter { surface, keys, .. } => {
                if self.strips.iter().all(|s| s.surface != surface) {
                    return;
                }
                // What is held was pressed for a program here, so nobody is told.
                taken.has_keys = true;
                let codes = keys.as_chunks().0.iter();
                let bits = codes.map(|code| modifier(u32::from_ne_bytes(*code)));
                taken.held = bits.fold(0, |all, bit| all | bit);
                if taken.has_crossed && !taken.is_locked {
                    // Whether the first question was heard may lie behind this one.
                    self.conn.display().sync(&self.qh, Done::Lock);
                }
                self.is_done();
            }
            E::Leave { .. } if taken.has_keys => self.lost(),
            E::Leave { .. } => taken.is_kept = false,
            E::Key {
                key,
                state: WEnum::Value(state),
                ..
            } => {
                let pressed = state != wl_keyboard::KeyState::Released;
                if taken.held != 0 {
                    taken.held &= !modifier(key);
                }
                if let Some(input) = Input::key(key, pressed) {
                    self.input(input);
                }
            }
            E::Modifiers { mods_depressed, .. } => {
                let bits = mods_depressed | taken.held;
                self.input(Input::Modifiers(bits));
            }
            _ => {}
        }
    }
}

/// One function for each kind of thing that tells something.
macro_rules! on {
    ($kind:ty, $data:ty, |$desk:ident, $from:ident, $event:ident, $told:pat_param| $do:expr) => {
        impl Dispatch<$kind, $data> for Desk {
            fn event(
                $desk: &mut Self,
                $from: &$kind,
                $event: <$kind as wayland_client::Proxy>::Event,
                $told: &$data,
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
                $do
            }
        }
    };
}

on!(WlRegistry, (), |desk, registry, event, ()| match event {
    wl_registry::Event::Global {
        name,
        interface,
        version,
    } => desk.found(registry, name, &interface, version),
    wl_registry::Event::GlobalRemove { name } => {
        desk.screens.remove(name);
        desk.stale = true;
    }
    _ => {}
});
on!(WlSeat, (), |desk, seat, event, ()| {
    if let wl_seat::Event::Capabilities {
        capabilities: WEnum::Value(has),
    } = event
    {
        desk.has(seat, has);
    }
});
on!(WlPointer, (), |desk, _pointer, event, ()| desk
    .on_pointer(event));
on!(WlKeyboard, (), |desk, _keyboard, event, ()| desk
    .on_keyboard(event));
on!(ZwpRelativePointerV1, (), |desk, _pointer, event, ()| {
    if let zwp_relative_pointer_v1::Event::RelativeMotion {
        utime_hi,
        utime_lo,
        dx,
        dy,
        ..
    } = event
    {
        let time = ((u64::from(utime_hi) << 32) | u64::from(utime_lo)) / 1000;
        // Our way back to where a button was pressed comes here while another one is held. It is no push.
        if !u32::try_from(time).is_ok_and(|time| desk.ours.contains(&time)) {
            desk.moved(dx, dy);
        }
    }
});
on!(ZwpLockedPointerV1, (), |desk, lock, event, ()| {
    let taken = desk.taken.as_mut();
    let Some(taken) = taken.filter(|t| t.lock.as_ref() == Some(lock)) else {
        return;
    };
    match event {
        zwp_locked_pointer_v1::Event::Locked => {
            taken.is_locked = true;
            desk.is_done();
        }
        _ => desk.lost(),
    }
});
on!(
    ZwpKeyboardShortcutsInhibitorV1,
    (),
    |desk, inhibitor, event, ()| {
        let taken = desk.taken.as_ref();
        let is_ours = taken.is_some_and(|t| t.inhibitor.as_ref() == Some(inhibitor));
        if is_ours && matches!(event, zwp_keyboard_shortcuts_inhibitor_v1::Event::Inactive) {
            desk.lost();
        }
    }
);
on!(ZwlrLayerSurfaceV1, u32, |desk, layer, event, id| {
    match event {
        zwlr_layer_surface_v1::Event::Configure {
            serial,
            width,
            height,
        } => {
            layer.ack_configure(serial);
            let strip = desk.strips.iter_mut().find(|s| s.id == *id);
            // Else sway answers each commit with one more of these.
            if let Some(strip) = strip.filter(|s| s.told != (width, height)) {
                strip.told = (width, height);
                let strip = &*strip;
                let size = |n: u32| i32::try_from(n).unwrap_or(1).max(1);
                strip.view.set_destination(size(width), size(height));
                strip.surface.attach(desk.pixel.as_ref(), 0, 0);
                strip.surface.commit();
            }
        }
        zwlr_layer_surface_v1::Event::Closed => {
            desk.forget(*id);
            for strip in desk.strips.extract_if(.., |s| s.id == *id) {
                strip.end();
            }
            desk.stale = true;
        }
        _ => {}
    }
});
on!(ZxdgOutputV1, u32, |desk, _output, event, name| {
    desk.screens.told(*name, &event);
    desk.stale = true;
});
on!(WlSurface, (), |desk, surface, event, ()| match event {
    wl_surface::Event::Enter { output } => desk.shown(surface, &output, true),
    wl_surface::Event::Leave { output } => desk.shown(surface, &output, false),
    _ => {}
});
on!(WlCallback, (), |desk, _callback, _event, ()| {
    desk.is_synced = true;
});
on!(WlCallback, Done, |desk, _callback, _event, done| {
    match done {
        Done::Lock => desk.lock_again(),
        Done::Keys => desk.kept_keys(),
        Done::GiveBack => desk.is_home(),
        Done::Given => desk.answered(),
        Done::NotAsked => desk.not_asked(),
        Done::Unlocked => desk.unlocked(),
    }
});

impl Desk {
    fn found(&mut self, registry: &WlRegistry, name: u32, interface: &str, version: u32) {
        let qh = &self.qh;
        match interface {
            "wl_seat" if self.seat.is_none() => {
                self.seat = Some(registry.bind(name, version.min(8), qh, ()));
            }
            "wl_compositor" => self.compositor = Some(registry.bind(name, 1, qh, ())),
            "wl_shm" => self.shm = Some(registry.bind(name, 1, qh, ())),
            "wp_viewporter" => self.viewporter = Some(registry.bind(name, 1, qh, ())),
            "zwlr_layer_shell_v1" => {
                self.layers = Some(registry.bind(name, version.min(4), qh, ()));
            }
            "zwp_pointer_constraints_v1" => {
                self.constraints = Some(registry.bind(name, 1, qh, ()));
            }
            "zwp_relative_pointer_manager_v1" => {
                self.relatives = Some(registry.bind(name, 1, qh, ()));
            }
            "zwp_keyboard_shortcuts_inhibit_manager_v1" => {
                self.inhibits = Some(registry.bind(name, 1, qh, ()));
            }
            "zwlr_virtual_pointer_manager_v1" => self.hands = Some(registry.bind(name, 1, qh, ())),
            hyprland_lock::NAME => {
                let qh = qh.clone();
                hyprland_lock::on_unlock(registry, name, move |conn| {
                    conn.display().sync(&qh, Done::Unlocked);
                    // Nobody else does before the next event.
                    let _ = conn.flush();
                });
            }
            "wp_cursor_shape_manager_v1" => self.shapes = Some(registry.bind(name, 1, qh, ())),
            _ => {
                self.screens.add(registry, name, interface, version, qh);
                self.stale = true;
            }
        }
    }

    fn has(&mut self, seat: &WlSeat, has: wl_seat::Capability) {
        let (qh, pointer) = (&self.qh, wl_seat::Capability::Pointer);
        if has.contains(pointer) && self.pointer.is_none() {
            if let Some(relatives) = &self.relatives {
                let pointer = seat.get_pointer(qh, ());
                let relative = relatives.get_relative_pointer(&pointer, qh, ());
                self.pointer = Some((pointer, relative));
            }
        } else if !has.contains(pointer)
            && let Some((_, relative)) = self.pointer.take()
        {
            relative.destroy();
            self.left();
        }
        if !has.contains(wl_seat::Capability::Keyboard) {
            self.keyboard = None;
        } else if self.keyboard.is_none() {
            self.keyboard = Some(seat.get_keyboard(&self.qh, ()));
        }
    }
}

delegate_noop!(Desk: ignore WlOutput);
delegate_noop!(Desk: ignore WlShm);
delegate_noop!(Desk: ignore WlBuffer);
delegate_noop!(Desk: WlCompositor);
delegate_noop!(Desk: WlShmPool);
delegate_noop!(Desk: WpViewporter);
delegate_noop!(Desk: WpViewport);
delegate_noop!(Desk: ZwlrLayerShellV1);
delegate_noop!(Desk: ZwpPointerConstraintsV1);
delegate_noop!(Desk: ZwpRelativePointerManagerV1);
delegate_noop!(Desk: ZwpKeyboardShortcutsInhibitManagerV1);
delegate_noop!(Desk: ZxdgOutputManagerV1);
delegate_noop!(Desk: WpCursorShapeManagerV1);
delegate_noop!(Desk: WpCursorShapeDeviceV1);
delegate_noop!(Desk: WlRegion);
delegate_noop!(Desk: ZwlrVirtualPointerManagerV1);
delegate_noop!(Desk: ZwlrVirtualPointerV1);

#[cfg(test)]
pub(super) mod tests {
    use std::sync::mpsc::Receiver;

    use super::super::virtual_input::tests::desktop;
    use super::*;

    /// They have just given all back, and the desktop has not answered yet.
    pub(in crate::kvm) async fn that_gave_back() -> Strips {
        let mut strips = strips("").await.expect("it opens");
        let desk = &mut strips.desk;
        desk.conn.display().sync(&desk.qh, Done::GiveBack);
        desk.back = Some(Instant::now() + LIMIT);
        strips
    }

    /// On a desktop that has all they need but this, and only answers that it has done all.
    async fn strips(lacks: &str) -> Result<Strips, String> {
        let names = NEEDS.into_iter().filter(|name| *name != lacks);
        Strips::on(desktop(names.collect()).0).await
    }

    const NEEDS: [&str; 8] = [
        "wl_seat",
        "wl_compositor",
        "wl_shm",
        "wp_viewporter",
        "zwlr_layer_shell_v1",
        "zwp_pointer_constraints_v1",
        "zwp_relative_pointer_manager_v1",
        "zxdg_output_manager_v1",
    ];

    /// Without one of these there is no strip, and the app says what is missing.
    #[tokio::test]
    async fn a_desktop_that_lacks_something_is_told() {
        assert!(strips("").await.is_ok());
        for lacks in NEEDS {
            let words = format!("this desktop has no {lacks}");
            assert_eq!(strips(lacks).await.err(), Some(words));
        }
    }

    const TURN: [(f64, i32); 2] = [(15.0, 120), (0.0, 0)];

    fn enter(desk: &mut Desk) {
        desk.on_pointer(wl_pointer::Event::Enter {
            serial: 0,
            surface: desk.strips[0].surface.clone(),
            surface_x: 0.0,
            surface_y: 300.0,
        });
    }

    fn button(time: u32, button: u32, state: ButtonState) -> wl_pointer::Event {
        wl_pointer::Event::Button {
            serial: 0,
            time,
            button,
            state: WEnum::Value(state),
        }
    }

    /// The pointer is on a strip.
    async fn at_an_edge() -> (Strips, Receiver<Vec<u8>>) {
        with_screens(1).await
    }

    async fn with_screens(count: usize) -> (Strips, Receiver<Vec<u8>>) {
        let names = NEEDS.into_iter().chain(["zwlr_virtual_pointer_manager_v1"]);
        let names = names.chain(std::iter::repeat_n("wl_output", count));
        let (conn, asked) = desktop(names.collect());
        let mut strips = Strips::on(conn).await.expect("it opens");
        let desk = &mut strips.desk;
        let rect = |x, width| ScreenRect {
            x,
            y: 0,
            width,
            height: 720,
        };
        let place = Place {
            edge: Edge::Right,
            rect: rect(1279, 1),
            output: 0,
            screen: rect(0, 1280),
        };
        desk.add(place).expect("a strip");
        desk.screens.outputs[0].screen = place.screen;
        desk.inside = Some(Inside {
            strip: desk.ids,
            serial: 0,
            at: (0.0, 300.0),
        });
        (strips, asked)
    }

    /// The left button was pressed there and given on, and the desktop has not answered yet.
    async fn that_gave_a_press() -> (Strips, Receiver<Vec<u8>>) {
        let (mut strips, asked) = at_an_edge().await;
        let desk = &mut strips.desk;
        desk.on_pointer(button(100, 272, ButtonState::Pressed));
        desk.give_pressed();
        assert_eq!(given_on(desk, &asked), [(272, 0), (272, 1)]);
        assert_eq!(desk.asked, 1);
        (strips, asked)
    }

    /// The buttons that our virtual pointer let go (0) and pressed (1) since the last time.
    fn given_on(desk: &Desk, asked: &Receiver<Vec<u8>>) -> Vec<(u32, u32)> {
        let mut all = asked_of_the_hand(desk, asked);
        all.retain(|(button, _)| matches!(button, 272 | 273));
        all
    }

    /// Also its ways, as Wayland writes them: 256 for each pixel.
    fn asked_of_the_hand(desk: &Desk, asked: &Receiver<Vec<u8>>) -> Vec<(u32, u32)> {
        const END: u32 = 1;
        let hand = desk.hand.as_ref().expect("a virtual pointer");
        hand.button(0, END, ButtonState::Released);
        flush(&desk.conn).expect("flush");
        let mut all = Vec::new();
        loop {
            let body = asked.recv_timeout(ANSWER).expect("the end");
            let words = body.as_chunks().0.iter();
            let words = words.map(|word| u32::from_ne_bytes(*word));
            match words.collect::<Vec<_>>()[..] {
                [_, END, 0] => return all,
                [_, what, how] => all.push((what, how)),
                _ => {}
            }
        }
    }

    /// The mouse goes on until the desktop hears of us. That comes here later, and the pointer goes that way in the program:
    /// before a button is let go there, and only once.
    #[tokio::test]
    async fn the_way_before_the_desktop_heard_of_us_is_not_lost() {
        let way = (2560, 0);
        let motion = |time, surface_x| wl_pointer::Event::Motion {
            time,
            surface_x,
            surface_y: 300.0,
        };
        let came_back = button(99, 272, ButtonState::Released);
        let let_go = button(101, 272, ButtonState::Released);
        let all = [
            (Some(came_back), vec![way], vec![]),
            // Not every desktop tells that we let it go.
            (Some(motion(99, 0.0)), vec![way], vec![]),
            (Some(let_go), vec![way, (272, 0)], vec![way]),
            (None, vec![], vec![(5120, 0)]),
        ];
        for (event, wanted, as_it_leaves) in all {
            let (mut strips, asked) = that_gave_a_press().await;
            let desk = &mut strips.desk;
            desk.on_pointer(motion(100, 10.0));
            event.into_iter().for_each(|event| desk.on_pointer(event));
            assert_eq!(asked_of_the_hand(desk, &asked), wanted);
            desk.on_pointer(motion(102, 20.0));
            desk.looks_again = true;
            desk.left();
            assert_eq!(asked_of_the_hand(desk, &asked), as_it_leaves);
            // The next time has nothing to do with it.
            enter(desk);
            desk.left();
            assert_eq!(asked_of_the_hand(desk, &asked), []);
        }
    }

    /// A double click that is heard at once: the pointer is in the program with the first one. Where another button is held it
    /// may still be here.
    #[tokio::test]
    async fn a_double_click_is_let_go_as_often_as_it_is_pressed() {
        let (mut strips, asked) = at_an_edge().await;
        let desk = &mut strips.desk;
        for (time, state) in [
            (100, ButtonState::Pressed),
            (101, ButtonState::Released),
            (102, ButtonState::Pressed),
            (103, ButtonState::Released),
        ] {
            desk.on_pointer(button(time, 272, state));
        }
        // Only the first one is let go before, as the second may be held already.
        let wanted = [(272, 0), (272, 1), (272, 0), (272, 1), (272, 0)];
        assert_eq!(given_on(desk, &asked), wanted);
        desk.on_pointer(button(104, 273, ButtonState::Pressed));
        desk.on_pointer(button(105, 272, ButtonState::Pressed));
        desk.on_pointer(button(106, 272, ButtonState::Released));
        let wanted = [(273, 0), (272, 0), (273, 1), (272, 1), (272, 0)];
        assert_eq!(given_on(desk, &asked), wanted);
    }

    /// Two buttons, one after the other: what comes back of the first says nothing about the second.
    #[tokio::test]
    async fn the_way_goes_on_until_the_last_comes_back() {
        let motion = |time, surface_x| wl_pointer::Event::Motion {
            time,
            surface_x,
            surface_y: 300.0,
        };
        let let_go = |time| button(time, 272, ButtonState::Released);
        for older in [let_go(99), motion(99, 10.0)] {
            let (mut strips, asked) = that_gave_a_press().await;
            let desk = &mut strips.desk;
            desk.on_pointer(button(110, 273, ButtonState::Pressed));
            desk.on_pointer(button(111, 273, ButtonState::Released));
            asked_of_the_hand(desk, &asked);
            desk.on_pointer(motion(112, 10.0));
            desk.on_pointer(older);
            desk.on_pointer(motion(113, 20.0));
            desk.on_pointer(let_go(109));
            assert_eq!(asked_of_the_hand(desk, &asked), [(5120, 0)]);
        }
    }

    /// The wheel puts the pointer nowhere, so the way ends with the button that was given on before it.
    #[tokio::test]
    async fn a_turn_of_the_wheel_makes_the_way_no_longer() {
        let (mut strips, asked) = that_gave_a_press().await;
        let desk = &mut strips.desk;
        // Held since before, so the pointer stays here.
        desk.down.push(273);
        let motion = |time, surface_x| wl_pointer::Event::Motion {
            time,
            surface_x,
            surface_y: 300.0,
        };
        let turn = |time| wl_pointer::Event::Axis {
            time,
            axis: WEnum::Value(Axis::VerticalScroll),
            value: 15.0,
        };
        desk.on_pointer(turn(110));
        desk.on_pointer(wl_pointer::Event::Frame);
        desk.on_pointer(motion(111, 10.0));
        desk.on_pointer(button(99, 272, ButtonState::Released));
        // Now the pointer goes there by itself.
        desk.on_pointer(motion(112, 20.0));
        desk.on_pointer(turn(109));
        desk.on_pointer(wl_pointer::Event::Frame);
        desk.on_pointer(motion(113, 30.0));
        desk.looks_again = true;
        desk.left();
        let mut all = asked_of_the_hand(desk, &asked);
        all.retain(|(what, _)| *what != 0);
        assert_eq!(all, [(2560, 0)]);
    }

    /// What was given on came back, as another button is held here. The next one may be held here, too, until it is let go.
    #[tokio::test]
    async fn after_a_press_that_came_back_the_next_is_let_go_first() {
        let (mut strips, asked) = that_gave_a_press().await;
        let desk = &mut strips.desk;
        desk.down.push(273);
        desk.on_pointer(button(99, 272, ButtonState::Released));
        desk.on_pointer(button(99, 272, ButtonState::Pressed));
        desk.on_pointer(button(101, 272, ButtonState::Released));
        desk.on_pointer(button(102, 273, ButtonState::Released));
        given_on(desk, &asked);
        desk.on_pointer(button(103, 272, ButtonState::Pressed));
        desk.on_pointer(button(104, 272, ButtonState::Released));
        assert_eq!(given_on(desk, &asked), [(272, 0), (272, 1), (272, 0)]);
    }

    /// With a second screen the way there is told, as there the user may have tied our pointer to one of them. What the mouse
    /// went meanwhile is in that way already.
    #[tokio::test]
    async fn with_two_screens_no_place_is_named() {
        let (mut strips, asked) = with_screens(2).await;
        let desk = &mut strips.desk;
        let motion = |surface_x| wl_pointer::Event::Motion {
            time: 100,
            surface_x,
            surface_y: 300.0,
        };
        desk.on_pointer(button(100, 272, ButtonState::Pressed));
        desk.on_pointer(motion(10.0));
        desk.give_pressed();
        let back = (-2560_i32).cast_unsigned();
        let wanted = [(272, 0), (0, 0), (back, 0), (272, 1), (2560, 0)];
        assert_eq!(asked_of_the_hand(desk, &asked), wanted);
        desk.on_pointer(motion(20.0));
        desk.on_pointer(button(99, 272, ButtonState::Released));
        desk.left();
        assert_eq!(asked_of_the_hand(desk, &asked), [(272, 0)]);
    }

    /// The first drag on such a desktop: it goes once from where it was pressed to where the mouse is.
    #[tokio::test]
    async fn the_first_drag_on_a_sticky_desktop_goes_its_way_once() {
        let (mut strips, asked) = that_gave_a_press().await;
        let desk = &mut strips.desk;
        desk.on_pointer(wl_pointer::Event::Motion {
            time: 100,
            surface_x: 10.0,
            surface_y: 300.0,
        });
        desk.answered();
        desk.on_pointer(button(101, 272, ButtonState::Released));
        let back = (-2560_i32).cast_unsigned();
        let wanted = [(272, 0), (0, 0), (back, 0), (272, 1), (2560, 0), (272, 0)];
        assert_eq!(asked_of_the_hand(desk, &asked), wanted);
    }

    /// It is given once more. If the button is still held, the strip stays until that is up.
    #[tokio::test]
    async fn a_press_that_was_lost_is_given_once_more() {
        for is_held in [false, true] {
            let (mut strips, asked) = that_gave_a_press().await;
            let desk = &mut strips.desk;
            let up = button(180, 272, ButtonState::Released);
            if is_held {
                desk.answered();
                assert!(desk.is_sticky && desk.strips.len() == 1);
                assert!(given_on(desk, &asked).is_empty());
                desk.on_pointer(up);
            } else {
                desk.on_pointer(up);
                desk.on_pointer(button(99, 272, ButtonState::Pressed));
                desk.answered();
            }
            // First what the first try holds is let go.
            assert_eq!(given_on(desk, &asked), [(272, 0), (272, 1), (272, 0)]);
            assert!(desk.is_sticky && desk.strips.is_empty());
            assert!(desk.given.is_empty() && desk.kept.is_empty());
            desk.on_pointer(button(180, 272, ButtonState::Released));
            assert!(given_on(desk, &asked).is_empty());
        }
    }

    /// Once that is known, nothing is given before the last button is up. Then it is all of it, as it came.
    #[tokio::test]
    async fn what_is_held_waits_on_a_sticky_desktop() {
        let (mut strips, asked) = at_an_edge().await;
        let desk = &mut strips.desk;
        desk.is_sticky = true;
        desk.on_pointer(button(100, 272, ButtonState::Pressed));
        desk.on_pointer(button(150, 273, ButtonState::Pressed));
        desk.give_wheel(TURN);
        desk.on_pointer(button(200, 272, ButtonState::Released));
        assert!(desk.hand.is_none() && desk.strips.len() == 1);
        desk.on_pointer(button(250, 273, ButtonState::Released));
        let all = [(272, 1), (273, 1), (272, 0), (273, 0)];
        assert_eq!(given_on(desk, &asked), all);
        assert!(desk.strips.is_empty() && desk.given.is_empty());
    }

    /// sway 1.9 puts its own time where we send 0, so what comes back is not known as ours. The second button explains it all
    /// the same. On a sticky desktop nothing comes back, and the next answer tells.
    #[tokio::test]
    async fn while_a_button_waits_nothing_is_concluded() {
        let (mut strips, asked) = that_gave_a_press().await;
        let desk = &mut strips.desk;
        desk.on_pointer(button(101, 273, ButtonState::Pressed));
        desk.on_pointer(button(5000, 272, ButtonState::Released));
        desk.on_pointer(button(5000, 272, ButtonState::Pressed));
        desk.answered();
        assert!(!desk.is_sticky && desk.is_given && desk.asked == 0);
        assert_eq!(desk.pressed, [273, 272]);
        assert_eq!(given_on(desk, &asked), [(272, 0)]);
        // That comes back, too, and then both go.
        desk.on_pointer(button(5000, 272, ButtonState::Released));
        let both = [(273, 0), (272, 0), (273, 1), (272, 1), (272, 0)];
        assert_eq!(given_on(desk, &asked), both);
        let surface = desk.strips[0].surface.clone();
        desk.on_pointer(wl_pointer::Event::Leave { serial: 0, surface });
        desk.answered();
        assert!(desk.looks_again && !desk.is_sticky);

        let (mut strips, asked) = that_gave_a_press().await;
        let desk = &mut strips.desk;
        desk.on_pointer(button(101, 273, ButtonState::Pressed));
        desk.answered();
        assert!(!desk.is_sticky);
        desk.on_pointer(button(200, 273, ButtonState::Released));
        desk.answered();
        assert!(desk.is_sticky && desk.strips.len() == 1);
        assert_eq!(given_on(desk, &asked), [(273, 0), (273, 1), (273, 0)]);
        desk.on_pointer(button(300, 272, ButtonState::Released));
        let all = [(272, 0), (272, 1), (273, 1), (273, 0), (272, 0)];
        assert_eq!(given_on(desk, &asked), all);
        assert!(desk.given.is_empty() && desk.kept.is_empty());
    }

    /// On a desktop that looks again nothing is given twice, also if a second button kept the pointer in the strip.
    #[tokio::test]
    async fn a_desktop_that_looks_again_is_not_asked_again() {
        let (mut strips, _asked) = that_gave_a_press().await;
        let desk = &mut strips.desk;
        desk.on_pointer(button(101, 273, ButtonState::Pressed));
        desk.on_pointer(button(99, 272, ButtonState::Pressed));
        desk.answered();
        assert!(!desk.is_sticky);
        assert_eq!(desk.pressed, [272, 273]);
        desk.give_pressed();
        let surface = desk.strips[0].surface.clone();
        desk.on_pointer(wl_pointer::Event::Leave { serial: 0, surface });
        desk.answered();
        assert!(desk.looks_again && !desk.is_sticky);
        assert!(!desk.ask());
    }

    /// What is dragged stays in the strip there, also when it is pushed outward.
    #[tokio::test]
    async fn a_drag_on_a_sticky_desktop_is_no_push() {
        let (mut strips, asked) = at_an_edge().await;
        let desk = &mut strips.desk;
        desk.is_sticky = true;
        desk.on_pointer(button(100, 272, ButtonState::Pressed));
        desk.moved(50.0, 0.0);
        assert!(!desk.is_pushing && !desk.cross());
        desk.on_pointer(button(200, 272, ButtonState::Released));
        assert_eq!(given_on(desk, &asked), [(272, 1), (272, 0)]);
    }

    #[tokio::test]
    async fn a_wheel_that_was_lost_is_given_once_more() {
        let (mut strips, _asked) = at_an_edge().await;
        let desk = &mut strips.desk;
        desk.turned_at = 100;
        desk.give_wheel(TURN);
        desk.answered();
        assert!(desk.is_sticky && desk.strips.is_empty());
        assert_eq!(desk.ours, [99, 99]);
    }

    /// It was pressed for the other computer, and is still held at home. On a sticky desktop the strips stay as long.
    #[tokio::test]
    async fn a_button_from_before_explains_a_lost_wheel() {
        let (mut strips, asked) = at_an_edge().await;
        let desk = &mut strips.desk;
        desk.back = Some(Instant::now() + LIMIT);
        desk.on_pointer(button(100, 273, ButtonState::Pressed));
        desk.back = None;
        desk.give_wheel(TURN);
        desk.answered();
        assert!(!desk.is_sticky);

        desk.is_sticky = true;
        desk.give_wheel(TURN);
        desk.on_pointer(button(200, 272, ButtonState::Pressed));
        desk.on_pointer(button(300, 272, ButtonState::Released));
        assert_eq!(desk.strips.len(), 1);
        desk.on_pointer(button(400, 273, ButtonState::Released));
        assert_eq!(given_on(desk, &asked), [(272, 1), (272, 0)]);
    }

    /// A lock screen lies over it.
    #[tokio::test]
    async fn a_hidden_strip_tells_nothing() {
        let (mut strips, _asked) = that_gave_a_press().await;
        let desk = &mut strips.desk;
        desk.strips[0].is_hidden = true;
        desk.answered();
        assert!(!desk.is_sticky);
    }

    /// Such as when the other computer goes. Else our virtual pointer would hold the button for ever.
    #[tokio::test]
    async fn a_strip_that_ends_before_the_answer_lets_go() {
        let (mut strips, asked) = that_gave_a_press().await;
        let desk = &mut strips.desk;
        desk.on_pointer(button(101, 273, ButtonState::Pressed));
        let strip = desk.strips.remove(0);
        desk.end(strip);
        assert_eq!(given_on(desk, &asked), [(272, 0)]);
    }

    #[tokio::test]
    async fn to_enter_a_new_strip_on_a_sticky_desktop_is_no_touch() {
        let (mut strips, _asked) = at_an_edge().await;
        let desk = &mut strips.desk;
        desk.is_sticky = true;
        enter(desk);
        assert!(!desk.is_pushing);
        desk.strips[0].since -= OPEN;
        enter(desk);
        assert!(desk.is_pushing);
    }

    #[tokio::test]
    async fn after_an_unlock_there_are_new_strips() {
        let (mut strips, asked) = at_an_edge().await;
        let desk = &mut strips.desk;
        // The other edge comes first, and the pointer is not there.
        desk.edges = vec![Edge::Bottom, Edge::Right];
        desk.strips[0].place.output = desk.screens.outputs[0].name;
        let before = desk.strips[0].id;
        desk.unlocked();
        desk.unlocked();
        desk.arrange();
        assert!(desk.strips.len() == 2 && desk.strips.iter().all(|s| s.id != before));
        desk.strips.reverse();
        let output = desk.screens.outputs[0].output.clone();
        for at in [1, 0] {
            let shown = desk.strips[at].surface.clone();
            desk.shown(&shown, &output, true);
        }
        // In 256ths of a pixel, one down and one up.
        let moves = asked_of_the_hand(desk, &asked);
        assert!(moves.ends_with(&[(0, 256), (0, 256_u32.wrapping_neg())]));
        // No hand has touched it, so where a key is needed the keyboard stays with the program.
        enter(desk);
        assert!(!desk.is_pushing);
        desk.moved(5.0, 0.0);
        assert!(desk.is_pushing);
        // The pointer was somewhere else, and comes later.
        desk.left();
        desk.unlocked();
        desk.arrange();
        enter(desk);
        assert!(desk.is_pushing);
        // A strip that is made while a click goes through would not get the pointer on Hyprland 0.57.
        desk.open = Some(Instant::now() + OPEN);
        desk.unlocked();
        assert!(!desk.stale);
        desk.close();
        assert!(desk.stale);
    }

    /// Its release was told to nobody. It must not keep the pointer from a push, nor another button from its click.
    #[tokio::test]
    async fn who_enters_a_strip_holds_nothing() {
        let (mut strips, asked) = at_an_edge().await;
        let desk = &mut strips.desk;
        desk.is_sticky = true;
        desk.on_pointer(button(100, 272, ButtonState::Pressed));
        enter(desk);
        desk.moved(5.0, 0.0);
        assert!(desk.is_pushing);
        desk.on_pointer(button(200, 273, ButtonState::Pressed));
        desk.on_pointer(button(300, 273, ButtonState::Released));
        assert_eq!(given_on(desk, &asked), [(273, 1), (273, 0)]);
    }

    /// Who holds one button and goes on clicking with another gets whole clicks, but not without end.
    #[tokio::test]
    async fn only_so_many_clicks_are_kept() {
        let (mut strips, asked) = at_an_edge().await;
        let desk = &mut strips.desk;
        desk.is_sticky = true;
        desk.on_pointer(button(100, 272, ButtonState::Pressed));
        for _ in 0..KEPT {
            desk.on_pointer(button(200, 273, ButtonState::Pressed));
            desk.on_pointer(button(200, 273, ButtonState::Released));
        }
        desk.on_pointer(button(300, 272, ButtonState::Released));
        let all = given_on(desk, &asked);
        assert_eq!(all.len(), KEPT + 2);
        assert_eq!((all[0], all[KEPT + 1]), ((272, 1), (272, 0)));
        let mut clicks = all[1..=KEPT].chunks(2);
        assert!(clicks.all(|click| click == [(273, 1), (273, 0)]));
    }

    /// Nothing could be given while the strip was hidden. The wheel after it must not bring that click.
    #[tokio::test]
    async fn an_old_click_does_not_come_with_the_wheel() {
        let (mut strips, asked) = that_gave_a_press().await;
        let desk = &mut strips.desk;
        desk.on_pointer(button(180, 272, ButtonState::Released));
        desk.strips[0].is_hidden = true;
        desk.answered();
        desk.strips[0].is_hidden = false;
        desk.give_wheel(TURN);
        desk.answered();
        assert!(desk.is_sticky);
        // Only the release of the first try.
        assert_eq!(given_on(desk, &asked), [(272, 0)]);
    }

    /// Only the last answer tells: the first is from before both buttons were given on.
    #[tokio::test]
    async fn two_answers_on_their_way() {
        let (mut strips, _asked) = that_gave_a_press().await;
        let desk = &mut strips.desk;
        desk.on_pointer(button(101, 273, ButtonState::Pressed));
        desk.on_pointer(button(99, 272, ButtonState::Pressed));
        desk.give_pressed();
        assert_eq!(desk.asked, 2);
        desk.answered();
        assert!(!desk.is_sticky);
        desk.answered();
        assert!(desk.is_sticky);
    }

    /// Where nothing can be given on, the desktop is never known. A click that is still kept there must not stop a push.
    #[tokio::test]
    async fn a_push_after_a_click_without_a_virtual_pointer() {
        let (mut strips, _asked) = at_an_edge().await;
        let desk = &mut strips.desk;
        desk.hands = None;
        desk.on_pointer(button(100, 272, ButtonState::Pressed));
        desk.on_pointer(button(150, 272, ButtonState::Released));
        assert!(!desk.is_sticky && desk.asked == 0);
        desk.moved(5.0, 0.0);
        assert!(desk.is_pushing);
    }

    /// Nothing could be given while it was hidden, or while a button from before was held. The wheel must not bring it later.
    #[tokio::test]
    async fn the_wheel_brings_no_click_that_is_over() {
        for was_hidden in [true, false] {
            let (mut strips, asked) = at_an_edge().await;
            let desk = &mut strips.desk;
            desk.strips[0].is_hidden = was_hidden;
            if !was_hidden {
                desk.back = Some(Instant::now() + LIMIT);
                desk.on_pointer(button(50, 273, ButtonState::Pressed));
                desk.back = None;
            }
            desk.on_pointer(button(100, 272, ButtonState::Pressed));
            desk.give_pressed();
            desk.on_pointer(button(180, 272, ButtonState::Released));
            if !was_hidden {
                desk.on_pointer(button(99, 272, ButtonState::Pressed));
                desk.answered();
                desk.on_pointer(button(200, 273, ButtonState::Released));
                assert!(!desk.is_sticky);
                assert_eq!(given_on(desk, &asked), [(272, 0), (272, 1), (272, 0)]);
            }
            desk.strips[0].is_hidden = false;
            desk.give_wheel(TURN);
            desk.answered();
            assert!(desk.is_sticky);
            assert!(given_on(desk, &asked).is_empty());
        }
    }
}
