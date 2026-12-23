// SPDX-License-Identifier: GPL-3.0-only

//! Whether something is dragged at home, on GNOME. The portal says nothing about a button that was
//! pressed before the pointer came to the edge. Two things can be asked through XWayland:
//! it knows the buttons that are held in X11 programs, and GNOME offers what is dragged out of any
//! other program as `XdndSelection`, and refuses it when nothing is dragged.
//! What stays unknown: a window that is moved, and marking text, in Wayland programs.
//!
//! XWayland is only asked if it runs already: it takes about 95 MB, and GNOME keeps it until logout.
//! While it is asked, the mouse and the keyboard are ours, so nothing here may block: a program can
//! keep the X server for itself for as long as it wants.

use std::io::ErrorKind::WouldBlock;
use std::os::fd::AsFd;
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream as StdStream;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt, Interest};
use tokio::net::UnixStream;
use tokio::sync::Semaphore;
use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::Event;
use x11rb::protocol::sync::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{
    AtomEnum, CloseDown, ConnectionExt, CreateWindowAux, EventMask, KeyButMask, PropMode, Window,
    WindowClass,
};
use x11rb::reexports::x11rb_protocol::{connect::Connect, parse_display::parse_display, xauth};
use x11rb::rust_connection::{DefaultStream, RustConnection};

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

fn text(e: impl std::fmt::Display) -> String {
    e.to_string()
}

/// `display`: the place of `DISPLAY`. An error if there is no answer within `limit`.
pub async fn held_at_home(display: Option<&str>, limit: Duration) -> Result<bool, String> {
    let Ok(display) = parse_display(display) else {
        return Ok(false);
    };
    let (number, screen) = (display.display, usize::from(display.screen));
    let sockets = std::fs::read_to_string("/proc/net/unix").map_err(text)?;
    if !runs(&sockets, number) {
        return Ok(false);
    }
    let place = PLACES.try_acquire().map_err(text)?;
    // On its own: whoever gives up, here or by dropping this, does not end the question.
    let ask = tokio::spawn(async move {
        let _place = place;
        tokio::time::timeout(LATE, ask(number, screen)).await
    });
    match tokio::time::timeout(limit, ask).await {
        Ok(Ok(Ok(held))) => held,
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
/// how far the server has come, so a last request is made that causes one.
async fn answered(
    conn: &RustConnection,
    socket: &UnixStream,
    window: Window,
) -> Result<(), String> {
    let (name, kind) = (AtomEnum::WM_NAME, AtomEnum::STRING);
    let last = conn.change_property(PropMode::REPLACE, window, name, kind, 8, 0, &[]);
    let last = last.map_err(text)?.sequence_number();
    conn.flush().map_err(text)?;
    loop {
        while let Some((_, at)) = conn.poll_for_event_with_sequence().map_err(text)? {
            if at >= last {
                return Ok(());
            }
        }
        more(socket).await?;
    }
}

async fn ask(number: u16, screen: usize) -> Result<bool, String> {
    let (conn, socket) = connect(number).await?;
    let root = conn.setup().roots.get(screen).ok_or("no screen")?.root;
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
    let check = atom("_NET_SUPPORTING_WM_CHECK")?;
    let pointer = conn.query_pointer(root).map_err(text)?;
    answered(&conn, &socket, window).await?;
    let selection = selection.reply().map_err(text)?.atom;
    let targets = targets.reply().map_err(text)?.atom;
    let check = check.reply().map_err(text)?.atom;
    let mask = u16::from(pointer.reply().map_err(text)?.mask);
    if mask & buttons() != 0 && idle(&conn, &socket, window).await? < FRESH.as_millis() {
        return Ok(true);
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
    if owner == x11rb::NONE || !check.is_some_and(|check| same_client(check, owner, ids)) {
        return Ok(false);
    }
    // GNOME Shell 46 ends, and the whole session with it, if it refuses this and our window is gone
    // by then. So the window stays until there is an answer, even if this program is killed now. It
    // is left behind in that case: nobody sees it, and it takes next to nothing.
    conn.set_close_down_mode(CloseDown::RETAIN_TEMPORARY)
        .map_err(text)?;
    conn.convert_selection(window, selection, targets, targets, x11rb::CURRENT_TIME)
        .map_err(text)?;
    conn.flush().map_err(text)?;
    loop {
        while let Some(event) = conn.poll_for_event().map_err(text)? {
            if let Event::SelectionNotify(e) = event
                && (e.requestor, e.selection) == (window, selection)
            {
                conn.set_close_down_mode(CloseDown::DESTROY_ALL)
                    .map_err(text)?;
                // The server skips what it has not read when the connection ends.
                answered(&conn, &socket, window).await?;
                return Ok(e.property != x11rb::NONE);
            }
        }
        more(&socket).await?;
    }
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

    #[test]
    fn the_wheel_and_the_modifiers_are_no_held_button() {
        let wheel = u16::from(KeyButMask::BUTTON4) | u16::from(KeyButMask::BUTTON5);
        let keys = u16::from(KeyButMask::SHIFT) | u16::from(KeyButMask::LOCK);
        assert_eq!(buttons() & (wheel | keys), 0);
        assert_eq!(buttons(), 0x700);
    }
}
