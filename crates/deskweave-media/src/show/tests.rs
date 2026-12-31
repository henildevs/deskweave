// SPDX-License-Identifier: GPL-3.0-only

//! What a hostile view can do to whoever is seen.

use std::fs::File;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use quinn::SendStream;
use tokio::sync::mpsc::unbounded_channel;
use tokio::time::timeout;

use super::*;
use crate::line::Peer;
use crate::message::{FromShow, HEAD};
use crate::tiles::{Decoder, part_numbers};
use crate::way::answer;
use crate::way::tests::one_end;

fn takes(takes: usize) -> Network {
    let way = Duration::ZERO;
    Network { takes, way }
}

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
    let line = tempfile::tempfile().expect("a file");
    seen_by(true, line, open, view).await
}

/// `seen`: whether anybody can see the view when it begins. `line`: in place of that to the service.
async fn seen_by<F: Future<Output = ()>>(
    seen: bool,
    line: File,
    open: Open,
    view: impl FnOnce(SendStream, Connection) -> F,
) -> End {
    let (socket, mine, to_show) = one_end();
    let (theirs, other, to_view) = one_end();
    let (order, orders) = unbounded_channel();
    order.send(Ok(to_view)).expect("it listens");
    let mouth = Box::leak(Box::new(Mouth::to(line)));
    let open = move |ends, says, gone| {
        open(Begin {
            always: false,
            token: None,
            ends,
            says,
            gone,
        })
    };
    let session = session(socket, mine, orders, mouth, false, open);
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

fn busy(_: Begin) -> Result<Box<dyn Source>, End> {
    Ok(Box::new(Busy([0; 64 * 64 * 4], &TAKEN)))
}

/// So the numbers that a view can confirm do not depend on the moment.
fn one_picture(_: Begin) -> Result<Box<dyn Source>, End> {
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

/// Also while nobody can see the view, the desktop is heard: here it tells that the display is gone.
#[tokio::test]
async fn a_display_that_goes_while_the_view_is_hidden_ends_it() {
    struct Goes(Busy, Instant);
    impl Source for Goes {
        fn wait(&mut self, limit: Option<Duration>) -> Result<Option<New>, End> {
            self.0.wait(limit)
        }

        fn grab(&mut self) -> Result<(Frame<'_>, &[Rect]), End> {
            self.0.grab()
        }

        fn heed(&mut self) -> Result<(), End> {
            let is_there = self.1.elapsed() < Duration::from_secs(2);
            is_there.then_some(()).ok_or(End::DisplayGone)
        }
    }
    static OTHER: AtomicU32 = AtomicU32::new(0);
    let begin = Instant::now();
    let goes = |_: Begin| -> Result<Box<dyn Source>, End> {
        Ok(Box::new(Goes(
            Busy([0; 64 * 64 * 4], &OTHER),
            Instant::now(),
        )))
    };
    let view = async |mut stream: SendStream, connection: Connection| {
        let _ = stream.write_all(&FromView::Seen(false).write()).await;
        let _ = connection.closed().await;
    };
    assert_eq!(against(goes, view).await, End::DisplayGone);
    assert!(begin.elapsed() < Duration::from_secs(8));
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

/// The view was let in, and that it can be seen is still on its way.
#[tokio::test]
async fn a_stop_before_the_first_word_of_the_view_is_told() {
    let socket = UdpSocket::bind("127.0.0.1:0").expect("a socket");
    let (mine, other) = (Mine::new().expect("a key"), Mine::new().expect("a key"));
    // It lets the call in, but never says a word. So the stop comes before that, however slow the machine is.
    let crypto = other.to_answer(mine.public().to_vec()).expect("a config");
    let config = quinn::ServerConfig::with_crypto(Arc::new(crypto));
    let at = ([127, 0, 0, 1], 0).into();
    let endpoint = quinn::Endpoint::server(config, at).expect("a socket");
    let peer = Peer {
        address: endpoint.local_addr().expect("an address"),
        key: other.public().to_vec(),
    };
    let (order, orders) = unbounded_channel();
    order.send(Ok(peer)).expect("it listens");
    let line = tempfile::tempfile().expect("a file");
    let mouth = Box::leak(Box::new(Mouth::to(line)));
    let session = session(socket, mine, orders, mouth, false, |_, _, _| {
        Err(End::Broken)
    });
    let view = async {
        let incoming = endpoint.accept().await.expect("a call");
        let connection = incoming.await.expect("the right key");
        order.send(Err(End::Stopped)).expect("it listens");
        timeout(Duration::from_secs(2), connection.closed()).await
    };
    let (end, heard) = tokio::join!(session, view);
    assert_eq!(end, End::Stopped);
    let Ok(quinn::ConnectionError::ApplicationClosed(said)) = heard else {
        panic!("{heard:?}");
    };
    assert_eq!(End::from_show(said.error_code.into()), End::Stopped);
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
    let open = |begin: Begin| {
        let ends = begin.ends;
        thread::spawn(move || {
            thread::sleep(Duration::from_secs(1));
            ends(End::Permission);
            ends(End::Broken);
        });
        static OTHER: AtomicU32 = AtomicU32::new(0);
        Ok(Box::new(Busy([0; 64 * 64 * 4], &OTHER)) as Box<dyn Source>)
    };
    let line = tempfile::NamedTempFile::new().expect("a file");
    let view = async |_stream: SendStream, connection: Connection| {
        let _ = connection.closed().await;
        // The other service may tell ours now, and that must not be the first to say it.
        let said = std::fs::read_to_string(line.path()).expect("a file");
        assert_eq!(said.matches(r#""why":"permission""#).count(), 1, "{said}");
    };
    let theirs = line.reopen().expect("a file");
    let session = seen_by(false, theirs, open, view);
    let end = timeout(Duration::from_secs(3), session).await;
    assert_eq!(end.expect("at once"), End::Permission);
}

/// Whoever asked works on elsewhere, and the desktop here asks for a while. The first picture goes out all the same, but only
/// that one, and the time for coming back counts from there.
#[tokio::test]
async fn a_view_that_is_hidden_from_the_beginning_gets_one_picture() {
    static HERE: AtomicU32 = AtomicU32::new(0);
    let open = |_| {
        thread::sleep(Duration::from_secs(3));
        Ok(Box::new(Busy([0; 64 * 64 * 4], &HERE)) as Box<dyn Source>)
    };
    let since = Instant::now();
    let view = async |mut stream: SendStream, connection: Connection| {
        let mut part = connection.accept_uni().await.expect("a picture");
        part.read_to_end(1 << 20).await.expect("a picture");
        for said in [FromView::Got(1), FromView::Drawn(1)] {
            stream.write_all(&said.write()).await.expect("it listens");
        }
        let _ = connection.closed().await;
    };
    let line = tempfile::tempfile().expect("a file");
    assert_eq!(seen_by(false, line, open, view).await, End::Hidden);
    let took = since.elapsed();
    assert!((32..36).contains(&took.as_secs()), "{took:?}");
    assert_eq!(HERE.load(Ordering::Relaxed), 1);
}

/// A desktop that has its answer at once is not worth a word.
#[tokio::test]
async fn the_view_hears_that_the_desktop_asks_only_while_it_does() {
    let line = tempfile::tempfile().expect("a file");
    let (view, mut heard) = channel(4);
    let says = says(Box::leak(Box::new(Mouth::to(line))), view);
    says(FromMedia::Desktop { asks: true });
    says(FromMedia::Desktop { asks: false });
    let soon = timeout(REALLY_ASKS + Duration::from_millis(500), heard.recv()).await;
    assert!(soon.is_err(), "it was answered at once");
    let since = Instant::now();
    says(FromMedia::Desktop { asks: true });
    let new = timeout(Duration::from_secs(5), heard.recv()).await;
    assert!(matches!(new, Ok(Some(Out::Note(Note::DesktopAsks)))));
    assert!(since.elapsed() >= REALLY_ASKS);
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
        // The first one goes out in any case. The next one is waited for when it is hidden.
        let mut part = connection.accept_uni().await.expect("a picture");
        part.read_to_end(1 << 20).await.expect("a picture");
        for said in [FromView::Got(1), FromView::Drawn(1)] {
            stream.write_all(&said.write()).await.expect("it listens");
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        let _ = stream.write_all(&FromView::Seen(false).write()).await;
        tokio::time::sleep(Duration::from_millis(1000)).await;
        connection.close(End::Closed.number().into(), b"");
    };
    assert_eq!(against(open, view).await, End::Closed);
    assert_eq!(SLOW.load(Ordering::Relaxed), 1);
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
fn a_way_is_slow_until_a_whole_picture_fits_again() {
    let ms = Duration::from_millis;
    let mut slow = Slow::default();
    slow.begins(ms(5_000));
    assert!(!slow.held(ms(75)), "what only might take long is not slow");
    // All that one picture had to wait counts together.
    assert!(slow.held(ms(51)));
    // The next one waits for nothing, but only because it is at half size.
    slow.begins(ms(126));
    assert!(slow.held(ms(0)));
    slow.begins(ms(124));
    assert!(!slow.held(ms(124)));
    // And what one waited does not count for the next.
    slow.begins(ms(5_000));
    assert!(!slow.held(ms(124)));
}

#[test]
fn a_hidden_view_does_not_make_the_way_slow() {
    let now = Instant::now();
    let shared = Shared {
        now: Mutex::new(Now {
            pace: Pace::new(now, takes(100_000)),
            seen: false,
            first: Some(now),
            wish: None,
            bell: None,
        }),
        changed: Condvar::new(),
    };
    let mut source = Busy([0; 64 * 64 * 4], &TAKEN);
    let hear = |after, said| {
        thread::sleep(Duration::from_millis(after));
        assert!(shared.hear(said, takes(100_000)).is_ok());
    };
    thread::scope(|scope| {
        scope.spawn(|| hear(300, FromView::Seen(true)));
        let (_, held) = shared.room(true, &mut source).expect("it goes on");
        assert!(shared.lock().seen, "it waited for the view");
        assert!(
            held < Duration::from_millis(100),
            "{held:?} of a hidden view"
        );
    });
    // In sight, but with two pictures that it has not drawn.
    for number in [1, 2] {
        (shared.lock().pace).sent(Instant::now(), number, number, 100, true);
    }
    thread::scope(|scope| {
        scope.spawn(|| {
            hear(300, FromView::Got(1));
            hear(0, FromView::Drawn(1));
        });
        let (_, held) = shared.room(true, &mut source).expect("it goes on");
        assert!(held > Duration::from_millis(100), "{held:?} of the way");
    });
}

/// Otherwise it would stay for ever as it was in the first moment.
#[test]
fn with_each_word_of_the_view_it_asks_what_the_network_takes_now() {
    let now = Instant::now();
    let shared = Shared {
        now: Mutex::new(Now {
            pace: Pace::new(now, takes(10_000)),
            seen: true,
            first: None,
            wish: None,
            bell: None,
        }),
        changed: Condvar::new(),
    };
    shared.lock().pace.sent(now, 1, 1, 20_000, false);
    assert_eq!(shared.lock().pace.room(now), None);
    assert!(shared.hear(FromView::Seen(true), takes(11_000)).is_ok());
    assert!(shared.lock().pace.room(now).is_some());
}

const SIDE: u16 = 512;

/// What the desktop needs to tell its news is not the way.
#[test]
fn the_time_of_the_desktop_does_not_hold_up() {
    const LONG: Duration = Duration::from_millis(100);
    struct Slow(&'static Shared);
    impl Source for Slow {
        fn wait(&mut self, _: Option<Duration>) -> Result<Option<New>, End> {
            Ok(None)
        }

        fn grab(&mut self) -> Result<(Frame<'_>, &[Rect]), End> {
            Err(End::DisplayGone)
        }

        fn heed(&mut self) -> Result<(), End> {
            thread::sleep(LONG);
            // Now the way is empty, so there is room, however late it is.
            assert!(self.0.lock().pace.got(Instant::now(), 1).is_ok());
            Ok(())
        }
    }
    let begin = Instant::now();
    let shared: &'static Shared = Box::leak(Box::new(Shared {
        now: Mutex::new(Now {
            pace: Pace::new(begin, takes(10_000)),
            seen: true,
            first: None,
            wish: None,
            bell: None,
        }),
        changed: Condvar::new(),
    }));
    shared.lock().pace.sent(begin, 1, 1, 20_000, false);
    let (_, held) = shared.room(false, &mut Slow(shared)).expect("room");
    assert!(held >= HEED, "{held:?}");
    assert!(begin.elapsed() - held >= LONG, "{held:?}");
}

/// Not only what it takes in the beginning.
#[tokio::test]
async fn what_the_network_takes_comes_from_the_connection() {
    let (socket, mine, to_show) = one_end();
    let (theirs, other, to_view) = one_end();
    let (called, answered) = tokio::join!(
        call(socket, &mine, to_view, std::future::pending()),
        answer(theirs, &other, to_show, true)
    );
    let (way, mut said, _) = called.expect("the right key");
    let (view, mut says) = answered.expect("the right key");
    let first = network(&way.connection);
    let shared = Shared {
        now: Mutex::new(Now {
            pace: Pace::new(Instant::now(), first),
            seen: true,
            first: None,
            wish: None,
            bell: None,
        }),
        changed: Condvar::new(),
    };
    let sends = async {
        let mut stream = way.connection.open_uni().await.expect("it is open");
        stream
            .write_all(&vec![0; 1024 * 1024])
            .await
            .expect("it is open");
        stream.finish().expect("it is open");
        std::future::pending::<()>().await;
    };
    let takes = async {
        let mut stream = view.connection.accept_uni().await.expect("it is open");
        while (stream.read_chunk(1024 * 1024, true).await).is_ok_and(|all| all.is_some()) {}
    };
    let speaks = async {
        loop {
            says.write_all(&FromView::Seen(true).write())
                .await
                .expect("it is open");
            tokio::time::sleep(Duration::from_millis(10)).await;
            let (heard, is) = (
                shared.lock().pace.network.takes,
                network(&way.connection).takes,
            );
            if heard == is && heard != first.takes {
                break;
            }
        }
    };
    tokio::select! {
        end = hear(&way.connection, &mut said, true, &shared) => panic!("{end:?}"),
        () = sends => {}
        ((), done) = async { tokio::join!(takes, timeout(Duration::from_secs(10), speaks)) } => {
            done.expect("it says what it takes now");
        }
    }
}

/// Large pictures that nothing makes smaller.
struct Large {
    hidden: &'static AtomicBool,
    /// How often the desktop was not hidden when somebody asked. That is before each part, and once before each picture.
    allowed: &'static AtomicU32,
    most: u8,
    bytes: Vec<u8>,
    pictures: u8,
    said: bool,
}
fn noise(seed: u8) -> Vec<u8> {
    let mut now = u32::from(seed) + 1;
    let mut next = || {
        now = now.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (now >> 24) as u8
    };
    (0..usize::from(SIDE).pow(2) * 4).map(|_| next()).collect()
}

/// Whether each dot is as `Large` had it in this picture. The fourth byte says nothing.
fn is_noise(decoder: &Decoder, seed: u8) -> bool {
    let picture = decoder.picture().expect("a picture");
    let drawn = noise(seed);
    let drawn = (drawn.as_chunks().0.iter()).map(|dot| u32::from_le_bytes(*dot) << 8);
    drawn.eq(picture.pixels.iter().map(|dot| dot << 8))
}

impl Large {
    fn new(hidden: &'static AtomicBool, most: u8) -> Self {
        Self {
            hidden,
            allowed: Box::leak(Box::default()),
            most,
            bytes: Vec::new(),
            pictures: 0,
            said: false,
        }
    }
}

impl Source for Large {
    fn wait(&mut self, limit: Option<Duration>) -> Result<Option<New>, End> {
        let begin = Instant::now();
        loop {
            let is = self.hidden.load(Ordering::Relaxed);
            if is != self.said {
                self.said = is;
                return Ok(Some(New::ScreenOff(is)));
            }
            if !is && self.pictures < self.most {
                return Ok(Some(New::Picture));
            }
            if limit.is_some_and(|limit| begin.elapsed() >= limit) {
                return Ok(None);
            }
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn grab(&mut self) -> Result<(Frame<'_>, &[Rect]), End> {
        self.bytes = noise(self.pictures);
        self.pictures += 1;
        let all = &[Rect {
            x: 0,
            y: 0,
            width: SIDE,
            height: SIDE,
        }];
        let frame = Frame::new(SIDE, SIDE, 120, usize::from(SIDE) * 4, &self.bytes);
        Ok((frame.expect("it fits"), all))
    }

    fn is_hidden(&mut self) -> Result<bool, End> {
        let is = self.hidden.load(Ordering::Relaxed);
        self.allowed.fetch_add((!is).into(), Ordering::Relaxed);
        Ok(is)
    }

    /// It would ask, too, and no part follows that.
    fn heed(&mut self) -> Result<(), End> {
        Ok(())
    }
}

/// The desktop gets dark or locked in the middle of a picture. The rest of it waits, and the next one comes, too. On a slow
/// machine both can be at half size at first, but in the end each dot is right.
#[tokio::test]
async fn nothing_leaves_while_the_desktop_is_hidden() {
    static IS_HIDDEN: AtomicBool = AtomicBool::new(false);
    static ALLOWED: AtomicU32 = AtomicU32::new(0);
    let open = |_| {
        Ok(Box::new(Large {
            allowed: &ALLOWED,
            ..Large::new(&IS_HIDDEN, 2)
        }) as Box<dyn Source>)
    };
    let view = async |mut say: SendStream, connection: Connection| {
        let mut decoder = Decoder::new();
        let mut lasting = Vec::new();
        // The number of the picture that is whole with it, and whether it is the last one with each dot.
        let mut next = async || loop {
            let mut stream = connection.accept_uni().await.expect("a stream");
            let mut head = [0; HEAD];
            stream.read_exact(&mut head).await.expect("its beginning");
            let Ok(FromShow::Part(_)) = FromShow::read(head) else {
                lasting.push(stream);
                continue;
            };
            let part = stream.read_to_end(1 << 20).await.expect("a part");
            let (number, _) = part_numbers(&part).expect("its numbers");
            let drawn = decoder.take(Instant::now(), part).expect("it is right");
            let mut said = vec![FromView::Got(number)];
            said.extend(drawn.as_ref().map(|drawn| FromView::Drawn(drawn.picture)));
            for said in said {
                say.write_all(&said.write()).await.expect("it listens");
            }
            break drawn.map(|drawn| (drawn.picture, is_noise(&decoder, 1)));
        };
        assert_eq!(next().await, None, "it has more than one part");
        IS_HIDDEN.store(true, Ordering::Relaxed);
        // What was allowed to go before that still comes, on a busy machine quite a lot. Nothing else does.
        let (mut came, mut drawn) = (1, Vec::new());
        loop {
            let mut one = pin!(next());
            if let Ok(whole) = timeout(Duration::from_millis(700), one.as_mut()).await {
                assert_eq!(whole, None, "the rest waits");
                came += 1;
                continue;
            }
            let allowed = ALLOWED.load(Ordering::Relaxed);
            // The first time it was asked before there was a picture.
            assert!(came < allowed, "{came} parts, asked {allowed} times");
            IS_HIDDEN.store(false, Ordering::Relaxed);
            // Not from the beginning: it can be in the middle of a part.
            drawn.extend(one.await);
            break;
        }
        while drawn.last().is_none_or(|(_, is_right)| !is_right) {
            drawn.extend(next().await);
        }
        assert_eq!(drawn[0], (1, false), "the rest of the first one");
        // The head of the first one is read already.
        let mut notes = [0; HEAD + 2];
        let [stream] = &mut lasting[..] else {
            panic!("{} streams besides the parts", lasting.len());
        };
        stream.read_exact(&mut notes).await.expect("two notes");
        let right = [Note::ScreenOff.write(), Note::ScreenOn.write()].concat();
        assert_eq!(notes, right[HEAD..]);
        connection.close(End::Closed.number().into(), b"");
    };
    // Mostly 3 s, but 16 on a Mac with 24 of these at once. Nothing here has to be fast: only a mistake never ends.
    let end = timeout(Duration::from_secs(60), against(open, view)).await;
    assert_eq!(end.expect("both come"), End::Closed);
}

/// The desktop is hidden for longer than a slow way may hold up a picture. That is not the way, so the rest is exact, too.
#[test]
fn a_hidden_desktop_is_no_slow_way() {
    static IS_HIDDEN: AtomicBool = AtomicBool::new(false);
    let source = Large::new(&IS_HIDDEN, 1);
    // So much finds room at once. Only a part that stays on its way for 2 s would have the next one wait.
    let mut taking = Taking::with(10_000_000, source);
    let mut decoder = Decoder::new();
    let mut take = |ms| {
        let part = taking.part(ms)?;
        taking.drawn(&part);
        let drawn = decoder.take(Instant::now(), part.bytes);
        Some(drawn.expect("it is right").is_some())
    };
    assert_eq!(take(5_000), Some(false), "it has more than one part");
    IS_HIDDEN.store(true, Ordering::Relaxed);
    while let Some(is_whole) = take(3 * GOOD_TIME.as_millis() as u64) {
        assert!(!is_whole, "the rest waits");
    }
    IS_HIDDEN.store(false, Ordering::Relaxed);
    while !take(5_000).expect("the rest") {}
    assert!(is_noise(&decoder, 0), "not as it was drawn");
}

/// `take_pictures` with a way and a view that do only what the test says.
struct Taking {
    shared: &'static Shared,
    /// So many bytes the way takes at once.
    takes: usize,
    out: Receiver<Out>,
}

impl Taking {
    fn new(source: impl Source + Send + 'static) -> Self {
        Self::with(100_000, source)
    }

    fn with(most: usize, source: impl Source + Send + 'static) -> Self {
        let shared: &'static Shared = Box::leak(Box::new(Shared {
            now: Mutex::new(Now {
                pace: Pace::new(Instant::now(), takes(most)),
                seen: true,
                first: None,
                wish: None,
                bell: None,
            }),
            changed: Condvar::new(),
        }));
        let (parts, out) = channel(1);
        thread::spawn(move || take_pictures(Box::new(source), shared, &parts));
        Self {
            shared,
            takes: most,
            out,
        }
    }

    fn next(&mut self, ms: u64) -> Option<Out> {
        let until = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < until {
            match self.out.try_recv() {
                Ok(new) => return Some(new),
                Err(_) => thread::sleep(Duration::from_millis(1)),
            }
        }
        None
    }

    /// The next part, whatever comes before it.
    fn part(&mut self, ms: u64) -> Option<Part> {
        loop {
            if let Out::Part(part) = self.next(ms)? {
                return Some(part);
            }
        }
    }

    fn hear(&self, said: FromView) {
        assert!(self.shared.hear(said, takes(self.takes)).is_ok());
    }

    fn drawn(&self, part: &Part) {
        self.hear(FromView::Got(part.number));
        if part.last {
            self.hear(FromView::Drawn(part.picture));
        }
    }

    /// The way takes nothing for a while, so the rest of the picture goes at half size. The last part of it is still to come
    /// to the view.
    fn soft_picture(&mut self) -> Part {
        let mut first = vec![self.part(5_000).expect("a beginning")];
        first.extend(std::iter::from_fn(|| self.part(400)));
        assert!(first.iter().all(|part| !part.last), "all fits at once");
        first.iter().for_each(|part| self.drawn(part));
        loop {
            let part = self.part(5_000).expect("the rest of it");
            if part.last {
                return part;
            }
            self.drawn(&part);
        }
    }

    fn sentence(&mut self) -> Note {
        loop {
            match self.next(5_000).expect("a sentence") {
                Out::Note(note) => return note,
                Out::Part(part) => self.drawn(&part),
                Out::Pointer(_) | Out::Screens(_) => {}
            }
        }
    }
}

/// What went out at half size comes again without loss, but only for somebody who sees it, and not from a hidden desktop.
#[test]
fn nothing_gets_sharp_for_nobody() {
    static IS_HIDDEN: AtomicBool = AtomicBool::new(false);
    let mut taking = Taking::new(Large::new(&IS_HIDDEN, 1));
    let last = taking.soft_picture();
    taking.hear(FromView::Seen(false));
    taking.drawn(&last);
    // One may have been on its way before that.
    if let Some(part) = taking.part(100) {
        taking.drawn(&part);
    }
    assert!(taking.part(700).is_none(), "nobody sees it");
    IS_HIDDEN.store(true, Ordering::Relaxed);
    taking.hear(FromView::Seen(true));
    assert!(taking.part(700).is_none(), "the desktop is hidden");
    IS_HIDDEN.store(false, Ordering::Relaxed);
    let part = taking.part(5_000).expect("now it gets sharp");
    assert!(part.last && part.picture > 1);
}

/// A large picture, and what comes after it.
struct Then {
    bytes: Vec<u8>,
    news: std::sync::mpsc::Receiver<New>,
    /// After the first picture the pointer moves all the time.
    restless: bool,
    pictures: u8,
    changed: [Rect; 1],
}

impl Then {
    fn new(restless: bool) -> (std::sync::mpsc::Sender<New>, Self) {
        let (tell, news) = std::sync::mpsc::channel();
        tell.send(New::Picture).expect("it is there");
        let nothing = Rect {
            x: 0,
            y: 0,
            width: 0,
            height: 0,
        };
        let then = Self {
            bytes: noise(0),
            news,
            restless,
            pictures: 0,
            changed: [nothing],
        };
        (tell, then)
    }
}

impl Source for Then {
    fn wait(&mut self, limit: Option<Duration>) -> Result<Option<New>, End> {
        if self.restless && self.pictures > 0 {
            thread::sleep(Duration::from_millis(1));
            return Ok(Some(New::Pointer));
        }
        let limit = limit.unwrap_or(Duration::from_secs(60));
        Ok(self.news.recv_timeout(limit).ok())
    }

    /// Only the first tile of it is new, after the first time.
    fn grab(&mut self) -> Result<(Frame<'_>, &[Rect]), End> {
        for row in self.bytes.chunks_mut(usize::from(SIDE) * 4).take(64) {
            row[..256]
                .iter_mut()
                .for_each(|byte| *byte = byte.wrapping_add(1));
        }
        self.pictures += 1;
        let all = if self.pictures == 1 { SIDE } else { 64 };
        self.changed = [Rect {
            x: 0,
            y: 0,
            width: all,
            height: all,
        }];
        let frame = Frame::new(SIDE, SIDE, 120, usize::from(SIDE) * 4, &self.bytes);
        Ok((frame.expect("it fits"), &self.changed))
    }
}

#[test]
fn while_the_pointer_moves_one_part_at_a_time_gets_sharp() {
    let (tell, then) = Then::new(false);
    let mut taking = Taking::new(then);
    let last = taking.soft_picture();
    taking.drawn(&last);
    tell.send(New::Pointer).expect("it waits");
    let one = taking.part(5_000).expect("something gets sharp");
    for _ in 0..8 {
        tell.send(New::Pointer).expect("it waits");
        assert!(taking.part(50).is_none(), "two at once");
    }
    assert_eq!(taking.sentence(), Note::Slow);
    taking.drawn(&one);
    // It goes, although nothing is new any more.
    assert_eq!(taking.sentence(), Note::Sharp);
    // And what the way does not hold up is exact again.
    tell.send(New::Picture).expect("it waits");
    let part = taking.part(5_000).expect("a picture");
    assert_eq!(part.bytes[16] >> 6, 2, "LZ4");
}

#[test]
fn all_gets_sharp_though_the_pointer_never_rests() {
    let (_tell, then) = Then::new(true);
    let mut taking = Taking::new(then);
    let last = taking.soft_picture();
    taking.drawn(&last);
    let begin = Instant::now();
    let mut parts = 0;
    while begin.elapsed() < Duration::from_secs(5)
        && let Some(part) = taking.part(700)
    {
        taking.drawn(&part);
        parts += 1;
    }
    assert!(parts > 0, "it stays less sharp");
    assert!(begin.elapsed() < Duration::from_secs(5), "it never ends");
}

/// Screens in one colour each, on which nothing happens. The third is dark, the fourth looks like the first, and the fifth is
/// gone.
struct Several {
    shown: u8,
    of: u8,
    bytes: Vec<u8>,
    is_new: bool,
    is_dark: bool,
    side: u16,
    /// Then the first one gets another size by itself.
    grows: bool,
    rung: std::sync::mpsc::Receiver<()>,
    ring: std::sync::mpsc::Sender<()>,
}

impl Several {
    fn new(of: u8) -> Self {
        let (ring, rung) = std::sync::mpsc::channel();
        Self {
            shown: 1,
            of,
            bytes: Vec::new(),
            is_new: true,
            is_dark: false,
            side: 64,
            grows: false,
            rung,
            ring,
        }
    }
}

impl Source for Several {
    fn wait(&mut self, limit: Option<Duration>) -> Result<Option<New>, End> {
        if self.is_dark != (self.shown == 3) {
            self.is_dark = !self.is_dark;
            return Ok(Some(New::ScreenOff(self.is_dark)));
        }
        if self.is_new && !self.is_dark {
            return Ok(Some(New::Picture));
        }
        if std::mem::take(&mut self.grows) {
            return Ok(Some(New::Picture));
        }
        let limit = limit.unwrap_or(Duration::from_secs(60));
        Ok(self.rung.recv_timeout(limit).ok().map(|()| New::Wish))
    }

    fn grab(&mut self) -> Result<(Frame<'_>, &[Rect]), End> {
        self.side += if self.is_new { 0 } else { 64 };
        self.is_new = false;
        // The one of the first is not that of the picture before.
        let (side, row) = (self.side, usize::from(self.side) * 4);
        self.bytes = vec![if self.shown == 4 { 1 } else { self.shown }; row * usize::from(side)];
        let all = &[Rect {
            x: 0,
            y: 0,
            width: 64,
            height: 64,
        }];
        let frame = Frame::new(side, side, 120, row, &self.bytes);
        Ok((frame.expect("it fits"), all))
    }

    fn screens(&self) -> (u8, u8) {
        (self.shown, self.of)
    }

    fn choose(&mut self, number: u8) -> Result<bool, End> {
        if number == self.shown || number == 5 {
            return Ok(false);
        }
        (self.shown, self.is_new) = (number, true);
        Ok(true)
    }

    fn bell(&self) -> Option<Bell> {
        let ring = self.ring.clone();
        Some(Box::new(move || {
            let _ = ring.send(());
        }))
    }
}

impl Taking {
    /// The next one, with nothing but answers of the view before it.
    fn screens(&mut self, ms: u64) -> (u32, u8, u8) {
        match self.next(ms) {
            Some(Out::Screens(Screens { picture, shown, of })) => (picture, shown, of),
            Some(_) => panic!("something else"),
            None => panic!("nothing"),
        }
    }

    fn picture(&mut self) -> u32 {
        match self.next(5_000) {
            Some(Out::Part(part)) => {
                self.drawn(&part);
                part.picture
            }
            _ => panic!("no picture"),
        }
    }
}

#[test]
fn a_chosen_screen_comes_with_its_number_and_each_wish_has_an_answer() {
    let mut taking = Taking::new(Several::new(5));
    // It is known before the first picture is.
    assert_eq!((taking.screens(5_000), taking.picture()), ((1, 1, 5), 1));
    assert!(taking.next(300).is_none(), "nobody has asked");
    // Nothing moves on the screens: the wish itself wakes it.
    taking.hear(FromView::Choose(2));
    assert_eq!((taking.screens(400), taking.picture()), ((2, 2, 5), 2));
    // The same, and one that is gone.
    for number in [2, 5] {
        let begin = Instant::now();
        taking.hear(FromView::Choose(number));
        assert_eq!(taking.screens(5_000), (2, 2, 5), "the old one stays");
        assert!(begin.elapsed() > CHANGE / 2, "not more often than that");
    }
}

#[test]
fn a_screen_that_is_dark_or_looks_the_same_is_an_answer_too() {
    let mut taking = Taking::new(Several::new(5));
    assert_eq!((taking.screens(5_000), taking.picture()), ((1, 1, 5), 1));
    // Without a picture, as the view has it already.
    taking.hear(FromView::Choose(4));
    assert_eq!(taking.screens(5_000), (1, 4, 5));
    taking.hear(FromView::Choose(3));
    let Some(Out::Note(Note::ScreenOff)) = taking.next(5_000) else {
        panic!("not dark");
    };
    assert_eq!(taking.screens(5_000), (1, 3, 5));
    // From there it goes on.
    taking.hear(FromView::Choose(2));
    let Some(Out::Note(Note::ScreenOn)) = taking.next(5_000) else {
        panic!("still dark");
    };
    assert_eq!((taking.screens(5_000), taking.picture()), ((2, 2, 5), 2));
}

#[test]
fn only_the_last_wish_counts_and_the_first_one_may_come_early() {
    let mut taking = Taking::new(Several::new(5));
    // Before anything has left.
    taking.hear(FromView::Choose(4));
    taking.hear(FromView::Choose(2));
    assert_eq!((taking.screens(5_000), taking.picture()), ((1, 1, 5), 1));
    assert_eq!((taking.screens(5_000), taking.picture()), ((2, 2, 5), 2));
    let begin = Instant::now();
    for number in [1, 2, 1, 4, 5, 1] {
        taking.hear(FromView::Choose(number));
    }
    assert_eq!((taking.screens(5_000), taking.picture()), ((3, 1, 5), 3));
    let took = begin.elapsed();
    assert!(took > CHANGE * 3 / 4 && took < CHANGE * 2, "{took:?}");
    assert!(taking.next(800).is_none(), "one wish, one answer");
}

/// The view keeps only one number that waits for its picture. With two of them under way its mark would name another screen
/// than the one in the picture.
#[test]
fn no_screen_is_chosen_before_the_last_one_is_drawn() {
    let mut taking = Taking::new(Several::new(5));
    for (picture, shown, next) in [(1, 1, 2), (2, 2, 1)] {
        assert_eq!(taking.screens(5_000), (picture, shown, 5));
        let Some(Out::Part(part)) = taking.next(5_000) else {
            panic!("no picture");
        };
        taking.hear(FromView::Got(part.number));
        taking.hear(FromView::Choose(next));
        assert!(taking.next(900).is_none(), "the view has not drawn it");
        // Nothing moves on the screens: this alone wakes it.
        taking.hear(FromView::Drawn(picture));
    }
    assert_eq!((taking.screens(400), taking.picture()), ((3, 1, 5), 3));
}

/// Such an answer names the last picture that has left, and the view may not have drawn that one yet.
#[test]
fn after_an_answer_without_a_picture_the_one_before_has_to_be_drawn_too() {
    let mut several = Several::new(5);
    several.grows = true;
    let mut taking = Taking::new(several);
    assert_eq!((taking.screens(5_000), taking.picture()), ((1, 1, 5), 1));
    let Some(Out::Part(part)) = taking.next(5_000) else {
        panic!("no second picture");
    };
    taking.hear(FromView::Got(part.number));
    taking.hear(FromView::Choose(4));
    assert_eq!(taking.screens(5_000), (2, 4, 5));
    taking.hear(FromView::Choose(2));
    assert!(taking.next(900).is_none(), "the view has not drawn it");
    taking.hear(FromView::Drawn(2));
    assert_eq!((taking.screens(400), taking.picture()), ((3, 2, 5), 3));
}

#[test]
fn with_one_screen_nothing_is_said_of_it() {
    let mut taking = Taking::new(Several::new(1));
    assert_eq!(taking.picture(), 1);
    taking.hear(FromView::Choose(1));
    taking.hear(FromView::Choose(2));
    assert!(taking.next(800).is_none());
}

/// A picture of another size waits for its turn. That the wish fails takes nothing from it.
#[test]
fn a_wish_that_fails_loses_no_picture() {
    let mut several = Several::new(5);
    several.grows = true;
    let mut taking = Taking::new(several);
    assert_eq!((taking.screens(5_000), taking.picture()), ((1, 1, 5), 1));
    assert!(taking.next(200).is_none(), "too early for another size");
    taking.hear(FromView::Choose(5));
    assert_eq!((taking.screens(5_000), taking.picture()), ((1, 1, 5), 2));
}
