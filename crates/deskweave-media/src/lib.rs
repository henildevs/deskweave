// SPDX-License-Identifier: GPL-3.0-only

//! The program for the picture of a screen (docs/plan/11-screen.md): `show` takes it, `view` shows it. The service starts
//! it, and it lives only while somebody looks. All that the two ends send each other is read here, in safe Rust.

pub mod capture;
mod end;
#[cfg(target_os = "linux")]
mod fence;
#[cfg(target_os = "macos")]
#[path = "fence/macos.rs"]
mod fence;
mod keys;
mod line;
pub mod look;
pub mod message;
mod pace;
mod process;
mod screen;
pub mod show;
pub mod tiles;
mod view;
mod way;

use std::pin::pin;
use std::thread;

use deskweave_core::screen_line::{FromMedia, ToMedia, Words, base64};

#[cfg(target_os = "linux")]
pub use capture::portal::ask::asks;
pub use end::End;
#[cfg(all(target_os = "macos", debug_assertions))]
pub use fence::LINE;
use keys::Mine;
pub use line::Mouth;
use look::{News, Say};
pub use screen::prepare;
pub use view::view;

/// What the view needs, and the way to the network.
pub struct View {
    pub name: String,
    pub colour: String,
    pub scale: f64,
    /// The desktop here is dark.
    pub dark: bool,
    pub words: Words,
    pub mouth: &'static Mouth,
    pub says: tokio::sync::mpsc::Sender<Say>,
    session: Box<dyn FnOnce(look::Tell) + Send>,
}

impl View {
    /// Begins to wait for the other end. `tell` is called in the thread of the network. When the session is over, the
    /// program ends.
    pub fn begin(&mut self, tell: impl Fn(News) + Send + Sync + 'static) {
        let session = std::mem::replace(&mut self.session, Box::new(|_| {}));
        thread::spawn(move || session(std::sync::Arc::new(tell)));
    }
}

/// `prepare` gives what takes the pictures, `view` what shows them.
pub fn run(prepare: show::Prepare, view: fn(View)) {
    process::protect();
    // Without a line nobody started us as they should.
    let Ok((mut ears, mouth)) = line::open() else {
        return;
    };
    // It lives as long as the program.
    let mouth: &'static Mouth = Box::leak(Box::new(mouth));
    let mut begin = || {
        let first = ears.next()?;
        let (ToMedia::Show { socket, .. } | ToMedia::View { socket, .. }) = &first else {
            return Err(End::Broken);
        };
        let socket = line::socket(socket).map_err(|_| End::Broken)?;
        let mine = Mine::new().map_err(|_| End::Broken)?;
        #[cfg(target_os = "macos")]
        process::whole_fence(matches!(first, ToMedia::View { .. }))?;
        Ok((first, socket, mine))
    };
    let (first, socket, mine) = match begin() {
        Ok(all) => all,
        Err(end) => return mouth.say_end(end),
    };
    let key = base64(mine.public());
    mouth.say(&FromMedia::Key { key });
    let orders = ears.listen(mouth);
    let (name, colour, scale, dark, words) = match first {
        ToMedia::View {
            name,
            colour,
            scale,
            dark,
            words,
            ..
        } => (name, colour, scale, dark, words),
        ToMedia::Show { always, token, .. } => {
            let show::Ready { is_all_open, open } = prepare(always, token.as_deref());
            if let Err(end) = process::fence(!is_all_open) {
                return mouth.say_end(end);
            }
            let renews = token.is_some();
            let open = move |ends, says, gone| {
                let source = open(show::Begin {
                    always,
                    token,
                    ends,
                    says,
                    gone,
                })?;
                if !is_all_open {
                    process::fence(false)?;
                }
                Ok(source)
            };
            return beside_main(move || {
                block_on(show::session(socket, mine, orders, mouth, renews, open));
            });
        }
        ToMedia::Peer { .. } | ToMedia::Stop => return mouth.say_end(End::Broken),
    };
    if let Err(end) = process::fence(true) {
        return mouth.say_end(end);
    }
    // The service has not looked at them.
    let Ok(words) = serde_json::from_value::<Words>(words) else {
        return mouth.say_end(End::NoView);
    };
    let (says, said) = look::mailbox();
    let answers = says.clone();
    let session = move |tell| {
        let session = look::session(socket, mine, orders, mouth, tell, (answers, said));
        mouth.say_end(block_on(session));
        std::process::exit(0);
    };
    view(View {
        name,
        colour,
        scale,
        dark,
        words,
        mouth,
        says,
        session: Box::new(session),
    });
}

#[cfg(not(target_os = "macos"))]
fn beside_main(session: impl FnOnce()) {
    session();
}

/// macOS tells some things only to the main thread, and only while that listens: one is that its own program, which takes the
/// pictures, died.
#[cfg(target_os = "macos")]
fn beside_main(session: impl FnOnce() + Send + 'static) {
    thread::spawn(move || {
        session();
        std::process::exit(0);
    });
    loop {
        objc2_core_foundation::CFRunLoop::run();
    }
}

/// Everything of the network in this thread.
fn block_on(session: impl Future<Output = End>) -> End {
    let mut end = End::Broken;
    let _ = process::block_on(pin!(async { end = session.await }));
    end
}
