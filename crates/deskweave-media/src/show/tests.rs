// SPDX-License-Identifier: GPL-3.0-only

//! What a hostile view can do to whoever is seen.

use std::pin::pin;
use std::sync::atomic::{AtomicU32, Ordering};

use quinn::SendStream;
use tokio::sync::mpsc::unbounded_channel;
use tokio::time::timeout;

use super::*;
use crate::line::Peer;
use crate::message::HEAD;
use crate::way::answer;

/// How often the screen of `busy` was taken.
static TAKEN: AtomicU32 = AtomicU32::new(0);

/// A small screen that is always another one, and counts.
struct Busy([u8; 64 * 64 * 4], &'static AtomicU32);

impl Source for Busy {
    fn wait(&mut self, _: Option<Duration>) -> Result<Option<New>, End> {
        thread::sleep(Duration::from_millis(5));
        Ok(Some(New::Picture))
    }

    fn grab(&mut self) -> Result<(Frame<'_>, &[Rect]), End> {
        let number = self.1.fetch_add(1, Ordering::Relaxed);
        self.0[..4].copy_from_slice(&number.to_le_bytes());
        let all = &[Rect {
            x: 0,
            y: 0,
            width: 64,
            height: 64,
        }];
        let frame = Frame::new(64, 64, 120, 64 * 4, &self.0);
        Ok((frame.expect("it fits"), all))
    }
}

/// Runs a session, with `view` at the other end. Gives why it ended.
async fn against<F: Future<Output = ()>>(
    open: Open,
    view: impl FnOnce(SendStream, Connection) -> F,
) -> End {
    seen_by(true, open, view).await
}

/// `seen`: whether anybody can see the view when it begins.
async fn seen_by<F: Future<Output = ()>>(
    seen: bool,
    open: Open,
    view: impl FnOnce(SendStream, Connection) -> F,
) -> End {
    let free = || UdpSocket::bind("127.0.0.1:0").expect("a socket");
    let (socket, theirs) = (free(), free());
    let (mine, other) = (Mine::new().expect("a key"), Mine::new().expect("a key"));
    let peer = |socket: &UdpSocket, key: &Mine| Peer {
        address: socket.local_addr().expect("an address"),
        key: key.public().to_vec(),
    };
    let (order, orders) = unbounded_channel();
    order.send(Ok(peer(&theirs, &other))).expect("it listens");
    let to_show = peer(&socket, &mine);
    let mouth = Box::leak(Box::new(Mouth::to(tempfile::tempfile().expect("a file"))));
    let session = session(socket, mine, orders, mouth, open);
    let mut attack = pin!(async {
        let (way, stream) = answer(theirs, &other, to_show, seen)
            .await
            .expect("the right key");
        view(stream, way.connection.clone()).await;
        way
    });
    let mut session = pin!(timeout(Duration::from_secs(60), session));
    let end = tokio::select! {
        end = &mut session => end,
        _way = &mut attack => return session.await.expect("it ends"),
    };
    // What the other side hears of it.
    let _ = timeout(Duration::from_secs(1), attack).await;
    end.expect("it ends")
}

fn busy(_: Ends) -> Result<Box<dyn Source>, End> {
    Ok(Box::new(Busy([0; 64 * 64 * 4], &TAKEN)))
}

/// So the numbers that a view can confirm do not depend on the moment.
fn one_picture(_: Ends) -> Result<Box<dyn Source>, End> {
    static OTHER: AtomicU32 = AtomicU32::new(0);
    struct One(Busy, bool);
    impl Source for One {
        fn wait(&mut self, _: Option<Duration>) -> Result<Option<New>, End> {
            if std::mem::replace(&mut self.1, true) {
                thread::sleep(Duration::from_secs(3600));
            }
            Ok(Some(New::Picture))
        }

        fn grab(&mut self) -> Result<(Frame<'_>, &[Rect]), End> {
            self.0.grab()
        }
    }
    Ok(Box::new(One(Busy([0; 64 * 64 * 4], &OTHER), false)))
}

#[tokio::test]
async fn what_cannot_be_ends_the_session() {
    let say = |all: &[FromView]| all.iter().flat_map(|one| one.write()).collect::<Vec<_>>();
    for bytes in [
        say(&[FromView::Got(2)]),
        say(&[FromView::Got(1), FromView::Got(1)]),
        say(&[FromView::Drawn(1)]),
        say(&[FromView::Got(1), FromView::Drawn(2)]),
        say(&[FromView::Got(1), FromView::Drawn(1), FromView::Drawn(1)]),
        vec![0; 5],
        vec![0xff; 5],
        // A part, as only the other side sends it.
        vec![0, 0, 0, 1, 1, 0],
        vec![0, 0, 0, 1, 6, 2],
    ] {
        let view = async |mut stream: SendStream, connection: Connection| {
            let mut first = connection.accept_uni().await.expect("the picture");
            first.read_to_end(1 << 20).await.expect("the picture");
            let _ = stream.write_all(&bytes).await;
            let _ = connection.closed().await;
        };
        assert_eq!(against(one_picture, view).await, End::Broken, "{bytes:?}");
    }
}

/// Nobody can see it: no picture is taken any more, and after 30 s it is over. If it comes back before that, it goes on.
#[tokio::test]
async fn a_hidden_view_gets_nothing() {
    let hidden = std::cell::Cell::new(Instant::now());
    let view = async |mut stream: SendStream, connection: Connection| {
        // It confirms everything, also what still comes. Otherwise the pictures would stop because of that. Each one
        // has one part.
        let mut number = 0;
        let mut look_for = async |time, stream: &mut SendStream| {
            let look = async {
                while let Ok(mut part) = connection.accept_uni().await {
                    part.read_to_end(1 << 20).await.expect("a picture");
                    number += 1;
                    for said in [FromView::Got(number), FromView::Drawn(number)] {
                        stream.write_all(&said.write()).await.expect("it listens");
                    }
                }
            };
            let _ = timeout(Duration::from_millis(time), look).await;
        };
        look_for(500, &mut stream).await;
        let mut before = 0;
        for is in [false, true] {
            let _ = stream.write_all(&FromView::Seen(is).write()).await;
            before = TAKEN.load(Ordering::Relaxed);
            look_for(2000, &mut stream).await;
        }
        let since = TAKEN.load(Ordering::Relaxed) - before;
        assert!(since > 20, "{since}");
        let _ = stream.write_all(&FromView::Seen(false).write()).await;
        hidden.set(Instant::now());
        look_for(500, &mut stream).await;
        let before = TAKEN.load(Ordering::Relaxed);
        assert!(before > 5, "{before}");
        look_for(5000, &mut stream).await;
        assert_eq!(TAKEN.load(Ordering::Relaxed), before);
        let _ = connection.closed().await;
    };
    assert_eq!(against(busy, view).await, End::Hidden);
    let took = hidden.get().elapsed();
    assert!((29..33).contains(&took.as_secs()), "{took:?}");
}

/// A screen that cannot be taken ends it with its own reason, and the other side hears that one.
#[tokio::test]
async fn the_reason_of_the_screen_goes_to_both() {
    let heard = std::cell::Cell::new(None);
    let view = async |_stream: SendStream, connection: Connection| {
        if let quinn::ConnectionError::ApplicationClosed(said) = connection.closed().await {
            heard.set(Some(End::from_show(said.error_code.into())));
        }
    };
    let end = against(|_| Err(End::NothingToShow), view).await;
    assert_eq!(end, End::NothingToShow);
    assert_eq!(heard.get(), Some(End::NothingToShow));
}

/// Each picture has another size, and then nothing changes any more. A new size may only come now and then, but the last
/// one has to come.
#[tokio::test]
async fn the_last_size_comes_in_the_end() {
    const WIDTHS: [u16; 8] = [64, 128, 64, 128, 64, 128, 64, 192];
    struct Sizes(usize);
    impl Source for Sizes {
        fn wait(&mut self, _: Option<Duration>) -> Result<Option<New>, End> {
            if self.0 == WIDTHS.len() {
                thread::sleep(Duration::from_secs(3600));
            }
            self.0 += 1;
            Ok(Some(New::Picture))
        }

        fn grab(&mut self) -> Result<(Frame<'_>, &[Rect]), End> {
            let width = WIDTHS[self.0 - 1];
            let frame = Frame::new(width, 64, 120, usize::from(width) * 4, &[7; 192 * 64 * 4]);
            Ok((frame.expect("it fits"), &[]))
        }
    }
    let view = async |mut stream: SendStream, connection: Connection| {
        let mut decoder = crate::tiles::Decoder::new();
        let mut number = 0;
        while decoder.picture().map(|picture| picture.width) != Some(192) {
            let mut part = connection.accept_uni().await.expect("the last one");
            let bytes = part.read_to_end(1 << 20).await.expect("a part");
            number += 1;
            let _ = stream.write_all(&FromView::Got(number).write()).await;
            let content = bytes[HEAD..].to_vec();
            if let Some(drawn) = decoder.take(Instant::now(), content).expect("a part") {
                let said = FromView::Drawn(drawn.picture).write();
                let _ = stream.write_all(&said).await;
            }
        }
        connection.close(End::Closed.number().into(), b"");
    };
    let open = |_| Ok(Box::new(Sizes(0)) as Box<dyn Source>);
    let end = timeout(Duration::from_secs(10), against(open, view));
    assert_eq!(end.await.expect("the last size"), End::Closed);
}

/// The computer is locked, say, while the thread that takes the pictures waits for the view, as nobody can see that.
#[tokio::test]
async fn the_screen_can_end_it_at_any_time() {
    let open = |ends: Ends| {
        thread::spawn(move || {
            thread::sleep(Duration::from_secs(1));
            ends(End::Permission);
            ends(End::Broken);
        });
        static OTHER: AtomicU32 = AtomicU32::new(0);
        Ok(Box::new(Busy([0; 64 * 64 * 4], &OTHER)) as Box<dyn Source>)
    };
    let view = async |_stream: SendStream, connection: Connection| {
        let _ = connection.closed().await;
    };
    let end = timeout(Duration::from_secs(3), seen_by(false, open, view)).await;
    assert_eq!(end.expect("at once"), End::Permission);
}

/// Something changes only after the view was hidden.
#[tokio::test]
async fn what_changes_after_it_was_hidden_is_not_taken() {
    static SLOW: AtomicU32 = AtomicU32::new(0);
    struct Slow(Busy);
    impl Source for Slow {
        fn wait(&mut self, _: Option<Duration>) -> Result<Option<New>, End> {
            thread::sleep(Duration::from_millis(600));
            Ok(Some(New::Picture))
        }

        fn grab(&mut self) -> Result<(Frame<'_>, &[Rect]), End> {
            self.0.grab()
        }
    }
    let open = |_| Ok(Box::new(Slow(Busy([0; 64 * 64 * 4], &SLOW))) as Box<dyn Source>);
    let view = async |mut stream: SendStream, connection: Connection| {
        tokio::time::sleep(Duration::from_millis(200)).await;
        let _ = stream.write_all(&FromView::Seen(false).write()).await;
        tokio::time::sleep(Duration::from_millis(1000)).await;
        connection.close(End::Closed.number().into(), b"");
    };
    assert_eq!(against(open, view).await, End::Closed);
    assert_eq!(SLOW.load(Ordering::Relaxed), 0);
}

/// There is always another picture, so the pointer is never the only thing that is new.
#[tokio::test]
async fn the_pointer_is_told_between_the_pictures() {
    static OTHER: AtomicU32 = AtomicU32::new(0);
    struct Pointing(Busy, u16);
    impl Source for Pointing {
        fn wait(&mut self, limit: Option<Duration>) -> Result<Option<New>, End> {
            self.0.wait(limit)
        }

        fn grab(&mut self) -> Result<(Frame<'_>, &[Rect]), End> {
            self.0.grab()
        }

        fn pointer(&mut self) -> Result<Vec<Pointer>, End> {
            self.1 += 1;
            Ok(vec![Pointer::Place(Some((self.1, 0)))])
        }
    }
    let open = |_| {
        let busy = Busy([0; 64 * 64 * 4], &OTHER);
        Ok(Box::new(Pointing(busy, 0)) as Box<dyn Source>)
    };
    let place = Pointer::Place(Some((1, 0))).write();
    let view = async |_stream: SendStream, connection: Connection| {
        // One stream is that of the picture, the other one lasts and has the pointer.
        let mut firsts = Vec::new();
        for _ in 0..2 {
            let mut stream = connection.accept_uni().await.expect("a stream");
            let mut first = vec![0; place.len()];
            stream.read_exact(&mut first).await.expect("its beginning");
            firsts.push((first, stream));
        }
        assert!(firsts.iter().any(|(first, _)| *first == place));
        connection.close(End::Closed.number().into(), b"");
    };
    let end = timeout(Duration::from_secs(5), against(open, view)).await;
    assert_eq!(end.expect("a pointer comes"), End::Closed);
}

#[test]
fn the_sentence_does_not_flicker() {
    let begin = Instant::now();
    let at = |ms| begin + Duration::from_millis(ms);
    let mut sentence = Sentence::default();
    // Only for a moment, twice.
    for (ms, is_soft) in [
        (0, true),
        (900, true),
        (950, false),
        (1000, true),
        (1900, true),
    ] {
        assert_eq!(sentence.next(at(ms), is_soft), None, "{ms}");
    }
    assert_eq!(sentence.next(at(2000), true), Some(Note::Slow));
    assert_eq!(sentence.next(at(2100), false), None);
    assert_eq!(sentence.ends_at(), Some(at(4000)));
    // Once more, and it still stands there.
    assert_eq!(sentence.next(at(3900), true), None);
    assert_eq!(sentence.next(at(6000), true), None);
    assert_eq!(sentence.next(at(6001), false), Some(Note::Sharp));
    assert_eq!(
        (sentence.next(at(6002), false), sentence.ends_at()),
        (None, None)
    );
}

#[test]
fn a_way_is_slow_until_a_picture_needs_far_less() {
    let ms = Duration::from_millis;
    let mut slow = Slow::default();
    slow.begins(ms(5_000));
    assert!(!slow.held(ms(200)), "what only might take long is not slow");
    // All that one picture had to wait counts together.
    assert!(slow.held(ms(51)));
    // The next one waits for nothing, but only because it is at half size.
    slow.begins(ms(126));
    assert!(slow.held(ms(0)));
    slow.begins(ms(124));
    assert!(!slow.held(ms(249)));
    // And what one waited does not count for the next.
    slow.begins(ms(5_000));
    assert!(!slow.held(ms(249)));
}

#[test]
fn a_hidden_view_does_not_make_the_way_slow() {
    let now = Instant::now();
    let shared = Shared {
        pace: Mutex::new((Pace::new(now, Duration::from_millis(1)), false)),
        changed: Condvar::new(),
    };
    let hear = |after, said| {
        thread::sleep(Duration::from_millis(after));
        assert!(shared.hear(said).is_ok());
    };
    thread::scope(|scope| {
        scope.spawn(|| hear(300, FromView::Seen(true)));
        let (_, held) = shared.room(true);
        assert!(shared.lock().1, "it waited for the view");
        assert!(
            held < Duration::from_millis(100),
            "{held:?} of a hidden view"
        );
    });
    // In sight, but with two pictures that it has not drawn.
    for number in [1, 2] {
        (shared.lock().0).sent(Instant::now(), number, number, 100, true);
    }
    thread::scope(|scope| {
        scope.spawn(|| {
            hear(300, FromView::Got(1));
            hear(0, FromView::Drawn(1));
        });
        let (_, held) = shared.room(true);
        assert!(held > Duration::from_millis(200), "{held:?} of the way");
    });
}
