// SPDX-License-Identifier: GPL-3.0-only

//! What a hostile sender can do to whoever looks. It has the right key: the other computer is paired, but somebody else
//! may have it.

use std::future::pending;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU32, AtomicUsize};

use tokio::sync::mpsc::unbounded_channel;
use tokio::time::timeout;

use super::*;
use crate::line::Peer;
use crate::message::part_head;
use crate::show::{self, New, Source};
use crate::tiles::{Decoder, Frame, LARGEST_PART, Rect};
use crate::way::{call, read_from_view};

/// Runs a session, with `sender` at the other end. Gives why it ended, how many bytes of parts lay with the view at most
/// if it takes nothing, and how many parts, notes and news of the pointer there were.
async fn against<F: Future<Output = ()>>(
    takes: bool,
    sender: impl FnOnce(Connection) -> F,
) -> (End, usize, usize) {
    against_and_count(takes, &Arc::default(), sender).await
}

/// The same, and `held` can be read while it runs.
async fn against_and_count<F: Future<Output = ()>>(
    takes: bool,
    held: &Arc<AtomicUsize>,
    sender: impl FnOnce(Connection) -> F,
) -> (End, usize, usize) {
    let (socket, theirs) = (free(), free());
    let port = |socket: &UdpSocket| socket.local_addr().expect("an address");
    let (mine, other) = (Mine::new().expect("a key"), Mine::new().expect("a key"));
    let (order, orders) = unbounded_channel();
    let peer = |socket, key: &Mine| Peer {
        address: port(socket),
        key: key.public().to_vec(),
    };
    order.send(Ok(peer(&theirs, &other))).expect("it listens");
    let to_view = peer(&socket, &mine);

    let (says, said) = mailbox();
    let parts = Arc::new(AtomicUsize::new(0));
    let tell: Tell = {
        let (held, parts) = (held.clone(), parts.clone());
        let hoard = std::sync::Mutex::new(Vec::new());
        Arc::new(move |new| {
            if let News::Pointer(..) | News::Note(..) = new {
                parts.fetch_add(1, Ordering::Relaxed);
            }
            if let News::Part(bytes, room) = new {
                parts.fetch_add(1, Ordering::Relaxed);
                if !takes {
                    held.fetch_add(bytes.len(), Ordering::Relaxed);
                    hoard.lock().expect("alone").push((bytes, room));
                }
            }
        })
    };
    let mouth = Box::leak(Box::new(Mouth::to(tempfile::tempfile().expect("a file"))));
    let session = session(socket, mine, orders, mouth, tell, (says, said));
    let attack = async {
        let (way, _stream, _) = call(theirs, &other, to_view, pending())
            .await
            .expect("the right key");
        sender(way.connection.clone()).await;
        // It does not say goodbye.
        let _ = way.connection.closed().await;
        pending().await
    };
    let end = tokio::select! {
        end = timeout(Duration::from_secs(60), session) => end.expect("it ends"),
        () = attack => unreachable!("it goes on for ever"),
    };
    let count = |n: &AtomicUsize| n.load(Ordering::Relaxed);
    (end, count(held), count(&parts))
}

fn free() -> UdpSocket {
    UdpSocket::bind("127.0.0.1:0").expect("a socket")
}

async fn send(connection: &Connection, bytes: &[u8]) {
    let Ok(mut stream) = connection.open_uni().await else {
        return;
    };
    let _ = stream.write_all(bytes).await;
    let _ = stream.finish();
}

/// How a part begins.
fn of_picture(number: u32, picture: u32) -> Vec<u8> {
    [number.to_be_bytes(), picture.to_be_bytes()].concat()
}

#[tokio::test]
async fn nonsense_ends_the_session() {
    let too_long = part_head(LARGEST_PART + 1).to_vec();
    let cut_off = [&part_head(100)[..], &[7; 50]].concat();
    let goes_on = [&part_head(20)[..], &[7; 21]].concat();
    let without_number = [&part_head(3)[..], &[7; 3]].concat();
    let from_a_view = FromView::Got(1).write();
    let strange_note = vec![0, 0, 0, 1, 3, 9];
    let cut_note = vec![0, 0, 0, 1, 3, 1];
    let two_parts = [&part_head(20)[..], &[7; 20], &part_head(20), &[7; 20]].concat();
    for bytes in [
        too_long,
        cut_off,
        goes_on,
        without_number,
        from_a_view,
        strange_note,
        cut_note,
        two_parts,
        Vec::new(),
        vec![0xff; 5],
    ] {
        let sender = async |connection: Connection| send(&connection, &bytes).await;
        assert_eq!(against(true, sender).await.0, End::Broken, "{bytes:?}");
    }
}

#[tokio::test]
async fn a_flood_of_notes_or_of_lasting_streams_ends_the_session() {
    let note = [0, 0, 0, 1, 3, 1];
    // They stay open: an end of a lasting stream would be a reason, too.
    let mut streams = Vec::new();
    // Once too often, and a place that is none.
    for flood in [note.repeat(41), vec![0, 0, 0, 3, 2, 0, 0, 0]] {
        let sender = async |connection: Connection| {
            let mut stream = connection.open_uni().await.expect("a stream");
            stream.write_all(&flood).await.expect("it goes out");
            streams.push(stream);
        };
        assert_eq!(against(true, sender).await.0, End::Broken);
    }
    let sender = async |connection: Connection| {
        for _ in 0..2 {
            let mut stream = connection.open_uni().await.expect("a stream");
            stream.write_all(&note).await.expect("it goes out");
            streams.push(stream);
        }
    };
    assert_eq!(against(true, sender).await.0, End::Broken);
}

#[test]
fn notes_may_come_for_hours() {
    let start = Instant::now();
    let mut notes = Notes::new(start);
    // Four in a second are never too many, and neither are all of them at once after a pause.
    for n in 0..40_000 {
        let now = start + Duration::from_millis(250) * n;
        assert!(!notes.are_too_many(now), "after {n}");
    }
    let later = start + Duration::from_secs(20_000);
    assert!((0..NOTES).all(|_| !notes.are_too_many(later)));
    assert!(notes.are_too_many(later + NOTES_WITHIN / 2));
}

/// As after a few seconds without a network, while the mouse moves on the other computer. What is said after it does not
/// wait, and neither does the end.
#[tokio::test]
async fn many_places_at_once_are_one_and_hold_up_nothing() {
    let places = Pointer::Place(Some((1, 2))).write().repeat(5000);
    let notes = [0, 0, 0, 1, 3, 1].repeat(20);
    let mut streams = Vec::new();
    let sender = async |connection: Connection| {
        let mut stream = connection.open_uni().await.expect("a stream");
        let all = [&places[..], &notes].concat();
        stream.write_all(&all).await.expect("it goes out");
        streams.push(stream);
        sleep(Duration::from_millis(700)).await;
        connection.close(End::Closed.number().into(), b"");
    };
    // Nobody takes the place here, so the view hears of it only once.
    let (end, _, news) = against(true, sender).await;
    assert_eq!((end, news), (End::Closed, 1 + 20));
}

#[test]
fn only_the_newest_place_and_shape_are_there() {
    let shape = |width| Shape {
        width,
        height: 1,
        hot_x: 0,
        hot_y: 0,
        pixels: vec![0; width.into()],
    };
    let newest = Newest::default();
    assert!(newest.put(Pointer::Shape(shape(1))));
    for x in 0..100 {
        assert!(!newest.put(Pointer::Place(Some((x, 5)))), "it knows");
    }
    assert!(!newest.put(Pointer::Shape(shape(2))));
    assert_eq!(newest.take(), (Some(Some((99, 5))), Some(shape(2))));
    assert_eq!(newest.take(), (None, None));
    assert!(newest.put(Pointer::Place(None)), "it has to hear of it");
    assert_eq!(newest.take(), (Some(None), None));
}

/// The view does not get round to it, as while it is moved on Windows. The sender goes on and on.
#[tokio::test]
async fn parts_that_nobody_takes_have_a_limit() {
    let part = [&of_picture(1, 1)[..], &vec![7; LARGEST_PART - 8]].concat();
    let part = [&part_head(LARGEST_PART)[..], &part].concat();
    let limit = PARTS * LARGEST_PART;
    let held = Arc::new(AtomicUsize::new(0));
    let sender = async |connection: Connection| {
        // It goes on until the end: a part that was given up would be a half one, and a reason of its own.
        let flood = connection.clone();
        tokio::spawn(async move {
            while flood.close_reason().is_none() {
                send(&flood, &part).await;
            }
        });
        // Until all is full and nothing leaves any more, however slow the computer is. Before that the end, which is sent
        // only once here, may get lost among the parts.
        let mut before = 0;
        loop {
            sleep(Duration::from_secs(1)).await;
            let sent = connection.stats().frame_tx.stream;
            let now = held.load(Ordering::Relaxed);
            if now > limit || now == limit && sent == before {
                break;
            }
            before = sent;
        }
        connection.close(End::Closed.number().into(), b"");
    };
    let (end, most, _) = against_and_count(false, &held, sender).await;
    assert_eq!(end, End::Closed);
    assert_eq!(most, limit, "as much as there is room, and no more");
}

/// None of them is ever complete, and they take the room of the good ones. Nothing grows, and the other side only harms itself.
#[tokio::test]
async fn half_parts_take_no_more_than_their_room() {
    let half = [&part_head(LARGEST_PART)[..], &vec![7; 1000]].concat();
    let mut streams = Vec::new();
    let sender = async |connection: Connection| {
        let flood = async {
            loop {
                let Ok(mut stream) = connection.open_uni().await else {
                    return;
                };
                let _ = stream.write_all(&half).await;
                streams.push(stream);
            }
        };
        let _ = timeout(Duration::from_secs(2), flood).await;
        sleep(Duration::from_secs(1)).await;
        connection.close(End::Closed.number().into(), b"");
    };
    let (end, held, parts) = against(false, sender).await;
    assert_eq!((end, held, parts), (End::Closed, 0, 0));
    assert!(streams.len() <= 2 * PARTS, "{}", streams.len());
}

/// It sends more and more, but never reads what we answer.
#[tokio::test]
async fn answers_that_nobody_reads_have_a_limit() {
    let sender = async |connection: Connection| {
        for number in 0u32.. {
            if connection.close_reason().is_some() {
                break;
            }
            let part = [&part_head(8)[..], &of_picture(number, 1)].concat();
            send(&connection, &part).await;
        }
    };
    let (end, _, parts) = against(true, sender).await;
    assert_eq!(end, End::Broken);
    assert!(parts > ANSWERS, "{parts}");
}

/// What the decoder says to a part that is wrong inside is tested there. Here: it says so at all.
#[test]
fn a_part_of_nothing_is_bad() {
    assert!(Decoder::new().take(Instant::now(), vec![7; 20]).is_err());
}

#[tokio::test]
async fn who_hides_it_before_the_connection_has_hidden_it() {
    let (socket, theirs) = (free(), free());
    let (mine, other) = (Mine::new().expect("a key"), Mine::new().expect("a key"));
    let peer = |socket: &UdpSocket, key: &Mine| Peer {
        address: socket.local_addr().expect("an address"),
        key: key.public().to_vec(),
    };
    let (to_show, to_view) = (peer(&theirs, &other), peer(&socket, &mine));
    let (order, orders) = unbounded_channel();
    let (says, said) = mailbox();
    let hides = says.try_send(Say::Tell(FromView::Seen(false)));
    hides.expect("it listens");
    let mouth = Box::leak(Box::new(Mouth::to(tempfile::tempfile().expect("a file"))));
    let session = session(socket, mine, orders, mouth, Arc::new(|_| {}), (says, said));
    let show = async {
        // First it reads that nobody sees it.
        sleep(Duration::from_millis(100)).await;
        order.send(Ok(to_show)).expect("it listens");
        let (way, mut stream, _) = call(theirs, &other, to_view, pending())
            .await
            .expect("the right key");
        let last = read_from_view(&way.connection, &mut stream);
        let next = timeout(Duration::from_secs(2), last).await;
        assert_eq!(next.expect("it says so"), Ok(FromView::Seen(false)));
    };
    tokio::select! {
        () = show => {}
        _ = session => unreachable!("it goes on"),
    }
}

/// Then the view has time for nothing else, not even for Close.
#[tokio::test]
async fn pictures_that_do_not_wait_for_the_view_end_the_session() {
    for (pictures, is_too_much) in [(2, false), (3, true)] {
        let sender = async |connection: Connection| {
            for number in 1..=pictures {
                let part = [&part_head(8)[..], &of_picture(number, number)].concat();
                send(&connection, &part).await;
            }
            sleep(Duration::from_millis(500)).await;
            connection.close(End::Closed.number().into(), b"");
        };
        let (end, _, parts) = against(true, sender).await;
        let should = if is_too_much {
            End::Broken
        } else {
            End::Closed
        };
        assert_eq!(end, should);
        assert!(parts <= 2, "{parts}");
    }
}

/// Close counts, too, when the other computer takes no answers any more.
#[tokio::test]
async fn an_end_does_not_wait_until_the_answers_have_room() {
    let (socket, theirs) = (free(), free());
    let (mine, other) = (Mine::new().expect("a key"), Mine::new().expect("a key"));
    let peer = |socket: &UdpSocket, key: &Mine| Peer {
        address: socket.local_addr().expect("an address"),
        key: key.public().to_vec(),
    };
    let (order, orders) = unbounded_channel();
    order.send(Ok(peer(&theirs, &other))).expect("it listens");
    let to_view = peer(&socket, &mine);
    let (says, said) = mailbox();
    let mouth = Box::leak(Box::new(Mouth::to(tempfile::tempfile().expect("a file"))));
    // What is said before that does not go out.
    let (tell, connected) = tokio::sync::oneshot::channel();
    let tell = std::sync::Mutex::new(Some(tell));
    let session = session(
        socket,
        mine,
        orders,
        mouth,
        Arc::new(move |new| {
            if let (News::Connected, Some(tell)) = (new, tell.lock().expect("ours").take()) {
                let _ = tell.send(());
            }
        }),
        (says.clone(), said),
    );
    let other = async {
        // It never reads.
        let _all = call(theirs, &other, to_view, pending())
            .await
            .expect("the right key");
        std::future::pending::<()>().await;
    };
    let view = async {
        connected.await.expect("they meet");
        // 9 bytes each. The other end has room for 64 KB.
        for number in 0..8000 {
            let what = Say::Tell(FromView::Got(number));
            says.send(what)
                .await
                .unwrap_or_else(|_| panic!("it listens"));
        }
        sleep(Duration::from_millis(500)).await;
        let _ = says.send(Say::End(End::Closed)).await;
        sleep(Duration::from_secs(1)).await;
    };
    tokio::select! {
        end = session => assert_eq!(end, End::Closed),
        () = other => {}
        () = view => panic!("it still goes on"),
    }
}

/// Everything is new in each picture, and each second it has another size.
struct Restless(Vec<u8>, u32, Instant);

impl Source for Restless {
    fn wait(&mut self, _: Option<Duration>) -> Result<Option<New>, End> {
        Ok(Some(New::Picture))
    }

    fn grab(&mut self) -> Result<(Frame<'_>, &[Rect]), End> {
        const ALL: &[Rect] = &[Rect {
            x: 0,
            y: 0,
            width: u16::MAX,
            height: u16::MAX,
        }];
        self.1 += 1;
        for (dot, bytes) in (0u32..).zip(self.0.as_chunks_mut::<4>().0) {
            let grain = (dot ^ self.1 << 16).wrapping_mul(0x9e37_79b1);
            *bytes = (grain ^ grain >> 15).to_le_bytes();
        }
        let width = 200 + self.2.elapsed().as_secs() as u16 % 2 * 40;
        let frame = Frame::new(width, 160, 120, usize::from(width) * 4, &self.0);
        Ok((frame.expect("it fits"), ALL))
    }
}

/// Passes everything on between two ends, but not every packet. Gives where each of them finds the other one.
fn lossy(one: SocketAddr, other: SocketAddr) -> (SocketAddr, SocketAddr) {
    let (to_one, to_other) = (Arc::new(free()), Arc::new(free()));
    let ends = [&to_one, &to_other].map(|s| s.local_addr().expect("an address"));
    for (from, out, to) in [
        (to_one.clone(), to_other.clone(), other),
        (to_other, to_one, one),
    ] {
        std::thread::spawn(move || {
            let mut packet = [0; 2000];
            for count in 1.. {
                let Ok((length, _)) = from.recv_from(&mut packet) else {
                    return;
                };
                if count % 23 != 0 {
                    let _ = out.send_to(&packet[..length], to);
                }
            }
        });
    }
    ends.into()
}

/// The rule of the pictures that wait is never broken by our own other end.
#[tokio::test]
async fn an_honest_end_is_never_too_fast() {
    static DRAWN: AtomicU32 = AtomicU32::new(0);
    let (socket, theirs) = (free(), free());
    let (mine, other) = (Mine::new().expect("a key"), Mine::new().expect("a key"));
    let address = |socket: &UdpSocket| socket.local_addr().expect("an address");
    let (for_view, for_show) = lossy(address(&socket), address(&theirs));
    let meets = |address, key: &Mine| {
        let (order, orders) = unbounded_channel();
        let key = key.public().to_vec();
        order.send(Ok(Peer { address, key })).expect("it listens");
        (order, orders)
    };
    let (_order, orders) = meets(for_view, &other);
    let (_other_order, other_orders) = meets(for_show, &mine);
    let mouth = || &*Box::leak(Box::new(Mouth::to(tempfile::tempfile().expect("a file"))));
    let (says, said) = mailbox();
    let (new, news) = std::sync::mpsc::channel();
    let answers = says.clone();
    std::thread::spawn(move || {
        let mut decoder = Decoder::new();
        for part in news {
            let News::Part(bytes, _room) = part else {
                continue;
            };
            if let Some(drawn) = decoder.take(Instant::now(), bytes).expect("a good part") {
                // Sometimes slower than the pictures come.
                std::thread::sleep(Duration::from_millis(u64::from(drawn.picture % 4) * 15));
                let _ = says.try_send(Say::Tell(FromView::Drawn(drawn.picture)));
                DRAWN.fetch_add(1, Ordering::Relaxed);
            }
        }
    });
    let tell: Tell = Arc::new(move |what| drop(new.send(what)));
    let open =
        |_, _| Ok(Box::new(Restless(vec![0; 240 * 160 * 4], 0, Instant::now())) as Box<dyn Source>);
    tokio::select! {
        end = session(socket, mine, orders, mouth(), tell, (answers, said)) => panic!("{end:?}"),
        end = show::session(theirs, other, other_orders, mouth(), open) => panic!("{end:?}"),
        () = sleep(Duration::from_secs(5)) => {}
    }
    let drawn = DRAWN.load(Ordering::Relaxed);
    // It went on. A slow Mac draws about 40 beside the other tests.
    assert!(drawn > 20, "{drawn}");
}
