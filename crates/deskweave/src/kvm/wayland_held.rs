// SPDX-License-Identifier: GPL-3.0-only

//! Whether something is dragged at home, on GNOME. The portal says nothing about a button that was
//! pressed before the pointer came to the edge. Two things can be asked through XWayland:
//! it knows the buttons that are held in X11 programs, and GNOME offers what is dragged out of any
//! other program as `XdndSelection`, and refuses it when nothing is dragged.
//! A window that is moved, and marking text, in Wayland programs shows in neither. There a strip
//! tells: a see-through X11 window along the edge. A window can only be entered by a pointer that
//! nobody holds, so with a button held the pointer does not get in.
//!
//! XWayland is only asked if it runs already: it takes about 95 MB, and GNOME keeps it until logout.
//! While it is asked, the mouse and the keyboard are ours, so nothing here may block: a program can
//! keep the X server for itself for as long as it wants.

use std::io::ErrorKind::WouldBlock;
use std::os::fd::AsFd;
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream as StdStream;
use std::pin::Pin;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt, Interest};
use tokio::net::UnixStream;
use tokio::sync::Semaphore;
use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::Event;
use x11rb::protocol::randr::{ConnectionExt as _, MonitorInfo};
use x11rb::protocol::sync::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{
    AtomEnum, CloseDown, ColormapAlloc, ConnectionExt, CreateWindowAux, EventMask, KeyButMask,
    PropMode, Property, QueryPointerReply, Screen, VisualClass, Window, WindowClass,
};
use x11rb::reexports::x11rb_protocol::{connect::Connect, parse_display::parse_display, xauth};
use x11rb::rust_connection::{DefaultStream, RustConnection};

use super::crossing::outer_edges;
use super::receiver::{Edge, ScreenRect};

/// For all of it: to connect, to ask, and to get the answers. That takes 1 to 2 ms.
pub const LIMIT: Duration = Duration::from_millis(50);

/// A question that nobody waits for any more goes on for so long, so that its window goes as well.
const LATE: Duration = Duration::from_secs(60);

/// So many questions at a time. The X server has room for about 250 programs, and sliding along the
/// edge asks again and again.
static PLACES: Semaphore = Semaphore::const_new(8);

/// A held button counts only if XWayland got input in this time. After a drag that ended outside of
/// every X11 window it goes on to say "held", until the pointer is over one again. During a real
/// drag it gets each motion, until the pointer is at the edge.
const FRESH: Duration = Duration::from_secs(2);

/// A list of files that is longer is not read. This much and one part more is kept of it.
pub const MAX_LIST: u32 = 4 * 1024 * 1024;

/// To read a list. It takes about 1 ms, and a program that has to write 10 000 files longer.
pub const READ_WAIT: Duration = Duration::from_millis(100);

/// Between two parts after that. Else a program that never ends its list keeps a core busy.
const PART_PAUSE: Duration = Duration::from_millis(100);

/// How thick a strip is. The pointer is given back 1 pixel inside the edge, and with the largest
/// scale of GNOME that can be 3 pixels of an X11 window.
const THICK: i32 = 6;
/// The pointer gets into a strip with the next picture or two, or not at all. What takes longer
/// counts as held, and the caller sees the pointer get in later.
const ENTER: Duration = Duration::from_millis(35);
/// So far from every strip is the place where XWayland believes the pointer to be.
const AWAY: i32 = 40;
/// The versions of Mutter on which the strip was tried. On 51 the pointer gets in only after the
/// input was given back, and some drags of a window hang then.
const TRIED: [&str; 5] = ["46", "47", "48", "49", "50"];

/// Ends with `true` when the pointer got into the strip: from then on no button is held. With
/// `false` when XWayland has ended. The strip is there for as long as this is.
pub type Entered = Pin<Box<dyn Future<Output = bool> + Send>>;

/// Whether something is held at home.
pub enum Home {
    Free,
    /// Free, and it was the strip that said so.
    Entered,
    Held,
    /// Files are dragged, out of a program that is not under XWayland.
    Files,
    /// The answer to [`dragged_list`].
    List(Vec<u8>),
    /// Nothing else says so, but the pointer did not get into the strip.
    NotEntered(Entered),
}

fn text(e: impl std::fmt::Display) -> String {
    e.to_string()
}

/// `display`: the place of `DISPLAY`. `edge`: where a strip may be shown. An error if there is no
/// answer within `limit`; a strip takes [`ENTER`] more.
pub async fn held_at_home(
    display: Option<&str>,
    edge: Option<Edge>,
    limit: Duration,
) -> Result<Home, String> {
    let home = asked(display, edge, false, limit).await?;
    let Home::NotEntered(mut entered) = home else {
        return Ok(home);
    };
    Ok(match tokio::time::timeout(ENTER, &mut entered).await {
        Ok(true) => Home::Entered,
        Ok(false) => return Err("it has ended".to_owned()),
        Err(_) => Home::NotEntered(entered),
    })
}

/// The files that are dragged, as the program wrote them. An error also if there are none.
#[cfg(feature = "drag")]
pub async fn dragged_list(display: Option<&str>, limit: Duration) -> Result<Vec<u8>, String> {
    match asked(display, None, true, limit).await? {
        Home::List(list) => Ok(list),
        _ => Err("no list".to_owned()),
    }
}

async fn asked(
    display: Option<&str>,
    edge: Option<Edge>,
    wants_list: bool,
    limit: Duration,
) -> Result<Home, String> {
    let Ok(display) = parse_display(display) else {
        return Ok(Home::Free);
    };
    let (number, screen) = (display.display, usize::from(display.screen));
    let sockets = std::fs::read_to_string("/proc/net/unix").map_err(text)?;
    if !runs(&sockets, number) {
        return Ok(Home::Free);
    }
    let place = PLACES.try_acquire().map_err(text)?;
    // On its own: whoever gives up, here or by dropping this, does not end the question.
    let ask = tokio::spawn(async move {
        let _place = place;
        tokio::time::timeout(LATE, ask(number, screen, edge, wants_list)).await
    });
    match tokio::time::timeout(limit, ask).await {
        Ok(Ok(Ok(home))) => home,
        _ => Err("no answer in time".to_owned()),
    }
}

/// Whether a program is connected to the X server. GNOME itself listens before it starts XWayland,
/// and starts it for the first program that connects.
fn runs(sockets: &str, number: u16) -> bool {
    let name = format!("/.X11-unix/X{number}");
    let connected = |line: &str| {
        let mut fields = line.split_whitespace();
        fields.nth(5) == Some("03") && fields.nth(1).is_some_and(|path| path.ends_with(&name))
    };
    sockets.lines().any(connected)
}

/// Like `RustConnection::connect`, but nothing in it blocks.
async fn connect(number: u16) -> Result<(RustConnection, UnixStream), String> {
    let path = format!("/tmp/.X11-unix/X{number}");
    let mut socket = UnixStream::connect(path).await.map_err(text)?;
    // Anybody can make a socket of that name, if there is none.
    let me = std::fs::metadata("/proc/self").map_err(text)?.uid();
    if socket.peer_cred().map_err(text)?.uid() != me {
        return Err("the X server is of another user".to_owned());
    }
    let same = StdStream::from(socket.as_fd().try_clone_to_owned().map_err(text)?);
    let (stream, (family, address)) = DefaultStream::from_unix_stream(same).map_err(text)?;
    let auth = xauth::get_auth(family, &address, number).ok().flatten();
    let (name, data) = auth.unwrap_or_default();
    let (mut connect, request) = Connect::with_authorization(name, data);
    socket.write_all(&request).await.map_err(text)?;
    loop {
        match socket.read(connect.buffer()).await.map_err(text)? {
            0 => return Err("the X server ended the connection".to_owned()),
            n if connect.advance(n) => break,
            _ => {}
        }
    }
    let setup = connect.into_setup().map_err(text)?;
    let conn = RustConnection::for_connected_stream(stream, setup).map_err(text)?;
    Ok((conn, socket))
}

/// Waits until `x11rb` can read more.
async fn more(socket: &UnixStream) -> Result<(), String> {
    socket.readable().await.map_err(text)?;
    // It reads the same socket behind the back of tokio, which has to forget that there was
    // something. The caller looks once more after that.
    let _ = socket.try_io(Interest::READABLE, || Err::<(), _>(WouldBlock.into()));
    Ok(())
}

/// After this, each `reply()` to a question that was asked before returns at once. An event tells
/// how far the server has come, so a last request is made that causes one. Returns whether somebody has
/// written to another property of the window meanwhile.
async fn answered(
    conn: &RustConnection,
    socket: &UnixStream,
    window: Window,
) -> Result<bool, String> {
    let (name, kind) = (AtomEnum::WM_NAME, AtomEnum::STRING);
    let last = conn.change_property(PropMode::REPLACE, window, name, kind, 8, 0, &[]);
    let last = last.map_err(text)?.sequence_number();
    conn.flush().map_err(text)?;
    let mut written = false;
    loop {
        while let Some((event, at)) = conn.poll_for_event_with_sequence().map_err(text)? {
            if at >= last {
                return Ok(written);
            }
            written |= is_written(&event);
        }
        more(socket).await?;
    }
}

fn is_written(event: &Event) -> bool {
    matches!(event, Event::PropertyNotify(e)
        if e.state == Property::NEW_VALUE && e.atom != u32::from(AtomEnum::WM_NAME))
}

/// What the owner has written for us. A long answer comes in parts: each time one is deleted, the owner
/// writes the next, and an empty one is the end.
async fn read(
    conn: &RustConnection,
    socket: &UnixStream,
    window: Window,
    (property, in_parts): (u32, u32),
) -> Result<Vec<u8>, String> {
    let (mut all, mut is_long) = (Vec::new(), false);
    let begin = tokio::time::Instant::now();
    loop {
        let part = conn.get_property(true, window, property, AtomEnum::ANY, 0, MAX_LIST / 4);
        let part = part.map_err(text)?;
        let mut written = answered(conn, socket, window).await?;
        let part = part.reply().map_err(text)?;
        if part.type_ == in_parts {
            is_long = true;
        } else {
            // What is too long is read to its end: the owner may still ask after our window.
            if all.len() < MAX_LIST as usize {
                all.extend_from_slice(&part.value);
            }
            if !is_long || part.value.is_empty() {
                return Ok(all);
            }
            if begin.elapsed() > READ_WAIT {
                tokio::time::sleep(PART_PAUSE).await;
            }
        }
        while !written {
            match conn.poll_for_event().map_err(text)? {
                Some(event) => written = is_written(&event),
                None => more(socket).await?,
            }
        }
    }
}

async fn ask(
    number: u16,
    screen: usize,
    edge: Option<Edge>,
    wants_list: bool,
) -> Result<Home, String> {
    let (conn, socket) = connect(number).await?;
    let screen = conn.setup().roots.get(screen).ok_or("no screen")?.clone();
    let root = screen.root;
    // Never shown. Answers come to it.
    let window = conn.generate_id().map_err(text)?;
    let aux = CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE);
    let class = WindowClass::INPUT_ONLY;
    conn.create_window(0, window, root, 0, 0, 1, 1, 0, class, 0, &aux)
        .map_err(text)?;
    conn.prefetch_extension_information(sync::X11_EXTENSION_NAME)
        .map_err(text)?;
    let atom = |name: &str| conn.intern_atom(false, name.as_bytes()).map_err(text);
    let selection = atom("XdndSelection")?;
    let targets = atom("TARGETS")?;
    let list = atom("text/uri-list")?;
    let in_parts = atom("INCR")?;
    let check = atom("_NET_SUPPORTING_WM_CHECK")?;
    let version = atom("_MUTTER_VERSION")?;
    let pointer = conn.query_pointer(root).map_err(text)?;
    answered(&conn, &socket, window).await?;
    let selection = selection.reply().map_err(text)?.atom;
    let targets = targets.reply().map_err(text)?.atom;
    let list = list.reply().map_err(text)?.atom;
    let in_parts = in_parts.reply().map_err(text)?.atom;
    let what = if wants_list { list } else { targets };
    let check = check.reply().map_err(text)?.atom;
    let version = version.reply().map_err(text)?.atom;
    let pointer = pointer.reply().map_err(text)?;
    if u16::from(pointer.mask) & buttons() != 0
        && idle(&conn, &socket, window).await? < FRESH.as_millis()
    {
        return Ok(Home::Held);
    }

    let owner = conn.get_selection_owner(selection).map_err(text)?;
    let check = conn.get_property(false, root, check, AtomEnum::WINDOW, 0, 1);
    let check = check.map_err(text)?;
    answered(&conn, &socket, window).await?;
    let owner = owner.reply().map_err(text)?.owner;
    let check = check.reply().map_err(text)?;
    let check = check.value32().and_then(|mut v| v.next());
    // A program that owns it has the button, if it drags: that was the first question. Some may
    // keep it for long after. Only the desktop itself can answer for the others.
    let ids = conn.setup().resource_id_mask;
    let Some(check) = check.filter(|check| *check != x11rb::NONE) else {
        return Ok(Home::Free);
    };
    if !same_client(check, owner, ids) {
        return strip(
            conn,
            socket,
            &screen,
            window,
            (check, version),
            edge,
            &pointer,
        )
        .await;
    }
    // GNOME Shell 46 ends, and the whole session with it, if it refuses this and our window is gone
    // by then. So the window stays until there is an answer, even if this program is killed now. It
    // is left behind in that case: nobody sees it, and it takes next to nothing.
    conn.set_close_down_mode(CloseDown::RETAIN_TEMPORARY)
        .map_err(text)?;
    conn.convert_selection(window, selection, what, what, x11rb::CURRENT_TIME)
        .map_err(text)?;
    conn.flush().map_err(text)?;
    loop {
        while let Some(event) = conn.poll_for_event().map_err(text)? {
            if let Event::SelectionNotify(e) = event
                && (e.requestor, e.selection) == (window, selection)
            {
                let answer = match e.property {
                    x11rb::NONE => None,
                    property => Some(read(&conn, &socket, window, (property, in_parts)).await?),
                };
                conn.set_close_down_mode(CloseDown::DESTROY_ALL)
                    .map_err(text)?;
                // The server skips what it has not read when the connection ends.
                answered(&conn, &socket, window).await?;
                if let Some(answer) = answer {
                    let is_list = |atom: &[u8]| *atom == list.to_ne_bytes();
                    return Ok(if wants_list {
                        Home::List(answer)
                    } else if answer.chunks(4).any(is_list) {
                        Home::Files
                    } else {
                        Home::Held
                    });
                }
                let check = (check, version);
                return strip(conn, socket, &screen, window, check, edge, &pointer).await;
            }
        }
        more(&socket).await?;
    }
}

/// Shows the strip, if this desktop was tried and an edge is given.
async fn strip(
    conn: RustConnection,
    socket: UnixStream,
    screen: &Screen,
    window: Window,
    (check, version): (Window, u32),
    edge: Option<Edge>,
    pointer: &QueryPointerReply,
) -> Result<Home, String> {
    let Some(edge) = edge else {
        return Ok(Home::Free);
    };
    let version = conn.get_property(false, check, version, AtomEnum::ANY, 0, 8);
    let version = version.map_err(text)?;
    let monitors = conn.randr_get_monitors(screen.root, true).map_err(text)?;
    answered(&conn, &socket, window).await?;
    if !tried(&version.reply().map_err(text)?.value) {
        return Ok(Home::Free);
    }
    let rect = |m: MonitorInfo| ScreenRect {
        x: m.x.into(),
        y: m.y.into(),
        width: m.width.into(),
        height: m.height.into(),
    };
    let monitors = monitors.reply().map_err(text)?.monitors;
    let monitors: Vec<_> = monitors.into_iter().map(rect).collect();
    let strips = strips(&monitors, edge);
    let old = (pointer.root_x.into(), pointer.root_y.into());
    // Not with a button held in an X11 program: that would see the pointer move. Nor does it matter
    // then, as the program keeps the pointer.
    let aside = aside(old, &strips, &monitors).filter(|_| u16::from(pointer.mask) & buttons() == 0);

    let mut depths = screen.allowed_depths.iter().filter(|d| d.depth == 32);
    let visual = depths.next().and_then(|d| {
        let mut visuals = d.visuals.iter();
        visuals.find(|v| v.class == VisualClass::TRUE_COLOR)
    });
    let visual = visual.ok_or("no see-through windows")?.visual_id;
    let colors = conn.generate_id().map_err(text)?;
    conn.create_colormap(ColormapAlloc::NONE, colors, screen.root, visual)
        .map_err(text)?;
    if let Some((x, y)) = aside {
        let (x, y) = (x.try_into().map_err(text)?, y.try_into().map_err(text)?);
        // Counted from our own window, which is never shown. Counted from the root, XWayland would hold
        // on to the real pointer if a program hides the cursor, and it could not leave the edge.
        conn.warp_pointer(x11rb::NONE, window, 0, 0, 0, 0, x, y)
            .map_err(text)?;
    }
    let aux = CreateWindowAux::new()
        .override_redirect(1)
        .background_pixel(0)
        .border_pixel(0)
        .colormap(colors)
        .event_mask(EventMask::ENTER_WINDOW);
    let (class, root) = (WindowClass::INPUT_OUTPUT, screen.root);
    for s in &strips {
        let id = conn.generate_id().map_err(text)?;
        let (x, y) = (s.x.try_into().map_err(text)?, s.y.try_into().map_err(text)?);
        let (w, h) = (s.width.try_into(), s.height.try_into());
        let (w, h) = (w.map_err(text)?, h.map_err(text)?);
        conn.create_window(32, id, root, x, y, w, h, 0, class, visual, &aux)
            .map_err(text)?;
        conn.map_window(id).map_err(text)?;
    }
    conn.flush().map_err(text)?;
    Ok(Home::NotEntered(Box::pin(async move {
        let entered = entered(&conn, &socket).await;
        entered
            .inspect_err(|e| log::debug!("kvm: XWayland: {e}"))
            .is_ok()
    })))
}

async fn entered(conn: &RustConnection, socket: &UnixStream) -> Result<(), String> {
    loop {
        while let Some(event) = conn.poll_for_event().map_err(text)? {
            // Any program can send one, and that has this bit.
            if matches!(event, Event::EnterNotify(e) if e.response_type & 0x80 == 0) {
                return Ok(());
            }
        }
        more(socket).await?;
    }
}

fn tried(version: &[u8]) -> bool {
    let major = version.split(|b| *b == b'.').next();
    major.is_some_and(|major| TRIED.iter().any(|tried| tried.as_bytes() == major))
}

/// One for each part of the edge where the desktop ends, inside of it.
fn strips(monitors: &[ScreenRect], edge: Edge) -> Vec<ScreenRect> {
    let mut strips = outer_edges(monitors, edge);
    for s in &mut strips {
        match edge {
            Edge::Left => s.width = THICK as u32,
            Edge::Top => s.height = THICK as u32,
            Edge::Right => (s.x, s.width) = (s.x + 1 - THICK, THICK as u32),
            Edge::Bottom => (s.y, s.height) = (s.y + 1 - THICK, THICK as u32),
        }
    }
    strips
}

/// XWayland believes that the pointer is where an X11 window saw it last. In a strip it would say
/// "entered" at once, so then it is told another place: the middle of a monitor. The pointer on the
/// screen does not move.
fn aside(old: (i32, i32), strips: &[ScreenRect], monitors: &[ScreenRect]) -> Option<(i32, i32)> {
    let near = |at: i32, start: i32, len: u32| {
        (start - AWAY..start + len.cast_signed() + AWAY).contains(&at)
    };
    let clear = |(x, y): &(i32, i32)| {
        let mut strips = strips.iter();
        !strips.any(|s| near(*x, s.x, s.width) && near(*y, s.y, s.height))
    };
    if clear(&old) {
        return None;
    }
    let middle = |m: &ScreenRect| {
        (
            m.x + m.width.cast_signed() / 2,
            m.y + m.height.cast_signed() / 2,
        )
    };
    monitors.iter().map(middle).find(clear)
}

/// How many milliseconds ago XWayland got input.
async fn idle(conn: &RustConnection, socket: &UnixStream, window: Window) -> Result<u128, String> {
    let version = sync::initialize(conn, 3, 1).map_err(text)?;
    let counters = conn.sync_list_system_counters().map_err(text)?;
    answered(conn, socket, window).await?;
    version.reply().map_err(text)?;
    let mut counters = counters.reply().map_err(text)?.counters.into_iter();
    let counter = counters.find(|c| c.name == b"IDLETIME");
    let counter = counter.ok_or("no idle time")?.counter;
    let value = conn.sync_query_counter(counter).map_err(text)?;
    answered(conn, socket, window).await?;
    let value = value.reply().map_err(text)?.counter_value;
    u128::try_from((i64::from(value.hi) << 32) | i64::from(value.lo)).map_err(text)
}

fn buttons() -> u16 {
    [
        KeyButMask::BUTTON1,
        KeyButMask::BUTTON2,
        KeyButMask::BUTTON3,
    ]
    .into_iter()
    .fold(0, |all, one| all | u16::from(one))
}

/// The upper bits of an ID name the program that made it.
fn same_client(a: Window, b: Window, mask: u32) -> bool {
    a & !mask == b & !mask
}

#[cfg(test)]
mod tests {
    use x11rb::protocol::xproto::PropertyNotifyEvent;

    use super::*;

    #[test]
    fn windows_of_one_program_are_known_by_their_ids() {
        let mask = 0x1f_ffff;
        assert!(same_client(0x20_0004, 0x20_0011, mask));
        assert!(!same_client(0x20_0004, 0x80_0004, mask));
    }

    #[test]
    fn an_x_server_that_only_waits_for_its_first_program_does_not_run() {
        let line = |state, name| {
            format!("0000000000000000: 00000003 00000000 00000000 0001 {state} 4711 {name}")
        };
        let waits = format!(
            "Num RefCount Protocol Flags Type St Inode Path\n{}\n{}\n{}",
            line("01", "/tmp/.X11-unix/X0"),
            line("03", "/tmp/.X11-unix/X10"),
            line("03", "")
        );
        assert!(!runs(&waits, 0));
        assert!(runs(&waits, 10));
        assert!(runs(&line("03", "@/tmp/.X11-unix/X0"), 0));
    }

    /// The server tells us of both, and between them there is nothing to read yet.
    #[test]
    fn a_part_that_we_took_is_not_the_next_one() {
        let part = |state, atom: u32| {
            is_written(&Event::PropertyNotify(PropertyNotifyEvent {
                state,
                atom,
                ..PropertyNotifyEvent::default()
            }))
        };
        assert!(part(Property::NEW_VALUE, 400));
        assert!(!part(Property::DELETE, 400));
        assert!(!part(Property::NEW_VALUE, AtomEnum::WM_NAME.into()));
    }

    #[test]
    fn the_strip_is_only_for_tried_versions() {
        for version in ["46.0", "48.7", "50", "50.1", "50.rc"] {
            assert!(tried(version.as_bytes()), "{version}");
        }
        for version in ["", "4", "5", "45.9", "460.1", "51.0", "52", "x50", "\u{ff}"] {
            assert!(!tried(version.as_bytes()), "{version}");
        }
    }

    #[test]
    fn the_old_place_of_the_pointer_is_never_near_a_strip() {
        let rect = |x, y, width, height| ScreenRect {
            x,
            y,
            width,
            height,
        };
        // Beside a lower monitor, above and below its neighbour, the desktop ends in the middle.
        let two = [rect(0, 0, 1920, 1080), rect(1920, 200, 1280, 720)];
        let right = strips(&two, Edge::Right);
        let ends = [(1914, 0, 200), (1914, 920, 160), (3194, 200, 720)];
        assert_eq!(right, ends.map(|(x, y, long)| rect(x, y, 6, long)));
        assert_eq!(aside((1917, 100), &right, &two), Some((960, 540)));
        assert_eq!(aside((3199, 500), &right, &two), Some((960, 540)));
        assert_eq!(aside((1917, 500), &right, &two), None, "no strip there");
        assert_eq!(aside((1000, 500), &right, &two), None);
        for (edge, at) in [
            (Edge::Left, rect(0, 0, 6, 1080)),
            (Edge::Bottom, rect(0, 1074, 1920, 6)),
            (Edge::Top, rect(0, 0, 1920, 6)),
        ] {
            assert!(strips(&two, edge).contains(&at), "{edge:?}");
            for old in [(0, 0), (1919, 1079), (1920, 200), (3199, 919), (5, 5)] {
                let strips = strips(&two, edge);
                let place = aside(old, &strips, &two).unwrap_or(old);
                assert_eq!(aside(place, &strips, &two), None, "{edge:?} {old:?}");
            }
        }
        assert_eq!(strips(&[], Edge::Left), []);
        assert_eq!(aside((0, 0), &[], &[]), None);
    }

    #[test]
    fn the_wheel_and_the_modifiers_are_no_held_button() {
        let wheel = u16::from(KeyButMask::BUTTON4) | u16::from(KeyButMask::BUTTON5);
        let keys = u16::from(KeyButMask::SHIFT) | u16::from(KeyButMask::LOCK);
        assert_eq!(buttons() & (wheel | keys), 0);
        assert_eq!(buttons(), 0x700);
    }
}
