// SPDX-License-Identifier: GPL-3.0-only

//! Takes pictures of this desktop as a session does, and says what happens: `look <once|always> [token]`. For the tests on
//! real desktops. What it is told, a line each: `save <file>` writes the picture as PPM, as it was put together from what
//! changed; `wait <ms>` does nothing for so long; `end` ends the capture and the program.

#[cfg(not(target_os = "linux"))]
fn main() {}

#[cfg(target_os = "linux")]
fn main() {
    linux::run();
}

#[cfg(target_os = "linux")]
mod linux {
    use std::io::{BufRead as _, Write as _};
    use std::os::fd::{AsFd as _, AsRawFd as _};
    use std::sync::mpsc::channel;
    use std::time::{Duration, Instant};

    use deskweave_media::capture::{Ask, Screen, Told};
    use deskweave_media::tiles::{Coder, Decoder, Offer};

    pub fn run() {
        let start = Instant::now();
        let say = move |what: String| {
            println!("{} {what}", start.elapsed().as_millis());
            std::io::stdout().flush().expect("somebody listens");
        };
        let mut words = std::env::args().skip(1);
        let ask = Ask {
            always: words.next().as_deref() == Some("always"),
            token: words.next(),
            tell: Box::new(move |told| match told {
                Told::Asks(asks) => say(format!("asks {asks}")),
                Told::Token(token) => say(format!("token {token}")),
                Told::Ended(end) => say(format!("over {end:?}")),
            }),
        };
        let mut screen = match Screen::open(ask) {
            Ok(screen) => screen,
            Err(e) => return say(format!("none {e:?}")),
        };
        say("open".into());
        let (tell, orders) = channel();
        std::thread::spawn(move || {
            for line in std::io::stdin().lock().lines() {
                tell.send(line.expect("text")).expect("it runs");
            }
        });
        let (mut coder, mut decoder) = (Coder::new(), Decoder::new());
        let mut size = None;
        let mut place = None;
        let mut pictures = 0;
        loop {
            while let Ok(order) = orders.try_recv() {
                match order.split_once(' ').unwrap_or((&order, "")) {
                    ("save", file) => {
                        let picture = decoder.picture().expect("a picture");
                        let mut out =
                            format!("P6 {} {} 255\n", picture.width, picture.height).into_bytes();
                        out.extend(
                            picture
                                .pixels
                                .iter()
                                .flat_map(|p| p.to_be_bytes()[1..].to_vec()),
                        );
                        std::fs::write(file, out).expect("written");
                        say(format!("saved {pictures}"));
                    }
                    ("wait", ms) => {
                        std::thread::sleep(Duration::from_millis(ms.parse().expect("a number")));
                        say("waited".into());
                    }
                    _ => {
                        drop(screen);
                        return say("closed".into());
                    }
                }
            }
            screen.want_picture();
            let news = match screen.news() {
                Ok(news) => news,
                Err(e) => return say(format!("end {e:?}")),
            };
            if news.pointer {
                let pointer = screen.pointer().expect("the pointer");
                if let Some(shape) = &pointer.shape {
                    let (hot, seen) = (
                        (shape.hot_x, shape.hot_y),
                        shape.pixels.iter().any(|p| p >> 24 > 0),
                    );
                    say(format!(
                        "shape {}x{} {hot:?} {seen}",
                        shape.width, shape.height
                    ));
                }
                if place != Some(pointer.place) {
                    place = Some(pointer.place);
                    say(format!("pointer {:?}", pointer.place));
                }
            }
            if news.picture {
                let (frame, changes) = match screen.grab() {
                    Ok(all) => all,
                    Err(e) => return say(format!("end {e:?}")),
                };
                let places = changes
                    .iter()
                    .take(3)
                    .map(|r| (r.x, r.y, r.width, r.height))
                    .collect::<Vec<_>>();
                let parts = match coder.offer(Instant::now(), frame, changes) {
                    Offer::Later(at) => {
                        std::thread::sleep(at.saturating_duration_since(Instant::now()));
                        let (frame, changes) = screen.grab().expect("a picture");
                        coder.offer(Instant::now(), frame, changes)
                    }
                    offer => offer,
                };
                pictures += 1;
                say(format!("picture {pictures} {parts:?} {places:?}"));
                while let Some(part) = coder.part(64 * 1024) {
                    decoder
                        .take(Instant::now(), part.bytes)
                        .expect("a good part");
                }
                // A program may show this colour, and nothing else does.
                let picture = decoder.picture().expect("a picture");
                let secret = picture.pixels.iter().filter(|p| *p << 8 == 0xff00_ff00);
                say(format!("secret {}", secret.count()));
                let now = decoder.picture().map(|p| (p.width, p.height, p.scale));
                if now != size {
                    size = now;
                    say(format!("size {size:?}"));
                }
            }
            let mut socket = libc::pollfd {
                fd: screen.as_fd().as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: it is one entry, and it lives until the call is over.
            unsafe { libc::poll(&raw mut socket, 1, 100) };
        }
    }
}
