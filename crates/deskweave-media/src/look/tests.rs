// SPDX-License-Identifier: GPL-3.0-only

//! What a hostile sender can do to whoever looks. It has the right key: the other computer is paired, but somebody else
//! may have it.

use std::sync::atomic::AtomicUsize;

use tokio::sync::mpsc::unbounded_channel;
use tokio::time::timeout;

use super::*;
use crate::line::Peer;
use crate::message::part_head;
use crate::tiles::{Decoder, LARGEST_PART};
use crate::way::{call, read_from_view};

/// Runs a session, with `sender` at the other end. Gives why it ended, how many bytes of parts lay with the view at most
/// if it takes nothing, and how many parts there were.
async fn against<F: Future<Output = ()>>(
    takes: bool,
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
    let (held, parts) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let tell: Tell = {
        let (held, parts) = (held.clone(), parts.clone());
        let hoard = std::sync::Mutex::new(Vec::new());
        Arc::new(move |new| {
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
        let (way, _stream, _) = call(theirs, &other, to_view).await.expect("the right key");
        sender(way.connection.clone()).await;
        // It does not say goodbye.
        let _ = way.connection.closed().await;
        std::future::pending().await
    };
    let end = tokio::select! {
        end = timeout(Duration::from_secs(30), session) => end.expect("it ends"),
        () = attack => unreachable!("it goes on for ever"),
    };
    let count = |n: &AtomicUsize| n.load(Ordering::Relaxed);
    (end, count(&held), count(&parts))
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
    // Each of them once too often, and a place that is none.
    let place = Pointer::Place(Some((1, 2))).write();
    for flood in [
        note.repeat(5),
        place.repeat(201),
        vec![0, 0, 0, 3, 2, 0, 0, 0],
    ] {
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

/// The view does not get round to it, as while it is moved on Windows. The sender goes on and on.
#[tokio::test]
async fn parts_that_nobody_takes_have_a_limit() {
    let part = [&part_head(LARGEST_PART)[..], &vec![7; LARGEST_PART]].concat();
    let sender = async |connection: Connection| {
        // It goes on until the end: a part that was given up would be a half one, and a reason of its own.
        let flood = connection.clone();
        tokio::spawn(async move {
            while flood.close_reason().is_none() {
                send(&flood, &part).await;
            }
        });
        // A slow computer needs 10 s for it.
        sleep(Duration::from_secs(15)).await;
        connection.close(End::Closed.number().into(), b"");
    };
    let (end, held, _) = against(false, sender).await;
    assert_eq!(end, End::Closed);
    assert_eq!(
        held,
        PARTS * LARGEST_PART,
        "as much as there is room, and no more"
    );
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
            let part = [&part_head(20)[..], &number.to_be_bytes(), &[7; 16]].concat();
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
        let (way, mut stream, _) = call(theirs, &other, to_view).await.expect("the right key");
        let last = read_from_view(&way.connection, &mut stream);
        let next = timeout(Duration::from_secs(2), last).await;
        assert_eq!(next.expect("it says so"), Ok(FromView::Seen(false)));
    };
    tokio::select! {
        () = show => {}
        _ = session => unreachable!("it goes on"),
    }
}
