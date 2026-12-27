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
    fn wait(&mut self) -> Result<New, End> {
        thread::sleep(Duration::from_millis(5));
        Ok(New::Picture)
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
        let (way, stream) = answer(theirs, &other, to_show, true)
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
        fn wait(&mut self) -> Result<New, End> {
            if std::mem::replace(&mut self.1, true) {
                thread::sleep(Duration::from_secs(3600));
            }
            Ok(New::Picture)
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
    assert_eq!(against(busy, view).await, End::Closed);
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
        fn wait(&mut self) -> Result<New, End> {
            if self.0 == WIDTHS.len() {
                thread::sleep(Duration::from_secs(3600));
            }
            self.0 += 1;
            Ok(New::Picture)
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
    let view = async |mut stream: SendStream, connection: Connection| {
        let _ = stream.write_all(&FromView::Seen(false).write()).await;
        let _ = connection.closed().await;
    };
    let end = timeout(Duration::from_secs(3), against(open, view)).await;
    assert_eq!(end.expect("at once"), End::Permission);
}
