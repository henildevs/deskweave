// SPDX-License-Identifier: GPL-3.0-only

//! Takes pictures of this desktop as a session does, and says what happens: `capture <once|always> [token]`. For the tests on
//! real desktops. What it is told, a line each: `save <file>` writes the picture as PPM, as it was put together from what
//! changed; `wait <ms>` does nothing for so long; `late <ms>` fetches the next picture only so long after the news of it; `end` ends
//! the capture and the program. Between all that it sleeps without a limit, as a session does.

#[cfg(not(target_os = "linux"))]
fn main() {}

#[cfg(target_os = "linux")]
fn main() {
    if !deskweave_media::asks() {
        linux::run();
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::fs::File;
    use std::io::{Read as _, Write as _};
    use std::os::fd::{AsFd as _, AsRawFd as _};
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
        let orders = std::io::stdin().as_fd().try_clone_to_owned();
        let mut orders = File::from(orders.expect("orders"));
        let (mut ordered, mut late) = (String::new(), Duration::ZERO);
        let (mut coder, mut decoder) = (Coder::new(), Decoder::new());
        let mut size = None;
        let mut place = None;
        let mut pictures = 0;
        loop {
            while let Some((order, rest)) = ordered.split_once('\n') {
                let (order, rest) = (order.to_owned(), rest.to_owned());
                ordered = rest;
                let time = |ms: &str| Duration::from_millis(ms.parse().expect("a number"));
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
                        std::thread::sleep(time(ms));
                        say("waited".into());
                    }
                    ("late", ms) => late = time(ms),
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
                let pointer = match screen.pointer() {
                    Ok(pointer) => pointer,
                    Err(e) => return say(format!("end {e:?}")),
                };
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
                std::thread::sleep(std::mem::take(&mut late));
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
                        let (frame, changes) = match screen.grab() {
                            Ok(all) => all,
                            Err(e) => return say(format!("end {e:?}")),
                        };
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
                let secret = picture.pixels.iter().filter(|p| *p << 8 == 0xff00_8000);
                say(format!("secret {}", secret.count()));
                let now = decoder.picture().map(|p| (p.width, p.height, p.scale));
                if now != size {
                    size = now;
                    say(format!("size {size:?}"));
                }
            }
            let wait = |fd| libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            };
            let mut both = [wait(screen.as_fd().as_raw_fd()), wait(orders.as_raw_fd())];
            // SAFETY: these are two entries, and they live until the call is over.
            unsafe { libc::poll(both.as_mut_ptr(), 2, -1) };
            if both[1].revents != 0 {
                let mut bytes = [0; 1024];
                let length = orders.read(&mut bytes).expect("orders");
                if length == 0 {
                    ordered.push_str("end\n");
                }
                ordered.push_str(std::str::from_utf8(&bytes[..length]).expect("text"));
            }
        }
    }
}
