// SPDX-License-Identifier: GPL-3.0-only

use std::future::pending;

use super::*;

fn at(ip: &str) -> UdpSocket {
    UdpSocket::bind((ip, 0)).expect("a socket")
}

fn peer(socket: &UdpSocket, key: &Mine) -> Peer {
    Peer {
        address: socket.local_addr().expect("an address"),
        key: key.public().to_vec(),
    }
}

/// Begins calls without end, and goes on with none of them. With `hears` it still says that the first answer has arrived.
async fn begin_calls(ip: &str, to: SocketAddr, hears: bool) {
    let new = |ip| {
        let socket = at(ip);
        socket.set_nonblocking(true).expect("a socket");
        tokio::net::UdpSocket::from_std(socket).expect("a socket")
    };
    let own = Endpoint::client(([127, 0, 0, 1], 0).into()).expect("a socket");
    let key = Mine::new().expect("a key");
    let mut packet = [0; 2000];
    let mut all = Vec::new();
    loop {
        let (between, from) = (new("127.0.0.1"), new(ip));
        let there = between.local_addr().expect("an address");
        let crypto = key.to_call(key.public().to_vec()).expect("a config");
        let call = own.connect_with(ClientConfig::new(Arc::new(crypto)), there, "weave");
        all.push(call.expect("a call"));
        let (length, back) = between.recv_from(&mut packet).await.expect("a packet");
        let _ = from.send_to(&packet[..length], to).await;
        if hears {
            let length = from.recv(&mut packet).await.expect("an answer");
            let _ = between.send_to(&packet[..length], back).await;
            let length = between.recv(&mut packet).await.expect("a packet");
            let _ = from.send_to(&packet[..length], to).await;
        }
        sleep(Duration::from_millis(4)).await;
    }
}

/// Each side has its own places, and a call only gets one when it has heard our answer.
#[tokio::test]
async fn calls_that_do_not_go_on_keep_nobody_out() {
    let (seen, looks) = (Mine::new().expect("a key"), Mine::new().expect("a key"));
    let (one, other) = (at("127.0.0.1"), at("127.0.0.1"));
    let (to_looks, to_seen) = (peer(&other, &looks), peer(&one, &seen));
    let to = to_looks.address;
    let both = async {
        let right = async {
            sleep(Duration::from_secs(1)).await;
            call(one, &seen, to_looks, pending()).await
        };
        let (called, answered) = tokio::join!(right, answer(other, &looks, to_seen, true));
        (called.err(), answered.err())
    };
    let strangers = async {
        // A Mac has only one address like this.
        if cfg!(not(target_os = "macos")) {
            begin_calls("127.0.0.2", to, true).await;
        }
        std::future::pending().await
    };
    tokio::select! {
        ends = both => assert_eq!(ends, (None, None)),
        () = begin_calls("127.0.0.1", to, false) => unreachable!("it goes on for ever"),
        () = strangers => unreachable!("it goes on for ever"),
    }
}

async fn two() -> (Way, Way, Peer, Mine) {
    let (seen, looks) = (Mine::new().expect("a key"), Mine::new().expect("a key"));
    let (one, other) = (at("127.0.0.1"), at("127.0.0.1"));
    let (to_looks, to_seen) = (peer(&other, &looks), peer(&one, &seen));
    let again = peer(&other, &looks);
    let (called, answered) = tokio::join!(
        call(one, &seen, to_looks, pending()),
        answer(other, &looks, to_seen, true)
    );
    let (called, answered) = (called.expect("the key"), answered.expect("the key"));
    (called.0, answered.0, again, seen)
}

#[tokio::test]
async fn nobody_comes_in_after_the_first() {
    let (_called, answered, to_looks, seen) = two().await;
    let more = call(at("127.0.0.1"), &seen, to_looks, pending());
    let somebody = tokio::select! {
        _ = more => panic!("it has 10 s"),
        somebody = timeout(Duration::from_secs(1), answered.endpoint.accept()) => somebody,
    };
    assert!(somebody.is_err());
}

#[tokio::test]
async fn nobody_goes_on_from_another_address() {
    let (called, answered, ..) = two().await;
    called.endpoint.rebind(at("127.0.0.1")).expect("a socket");
    let mut stream = called.connection.open_uni().await.expect("a stream");
    stream.write_all(b"here").await.expect("room");
    let comes = timeout(Duration::from_secs(1), answered.connection.accept_uni()).await;
    assert!(comes.is_err());
}

/// Each end takes only the reasons that the other one can have.
#[tokio::test]
async fn whoever_calls_knows_that_it_hears_a_view() {
    for (is_view, heard) in [(true, End::Closed), (false, End::Stopped)] {
        let (called, answered, ..) = two().await;
        let (one, other) = if is_view {
            (answered, called)
        } else {
            (called, answered)
        };
        one.connection.close(End::Stopped.number().into(), b"");
        other.connection.closed().await;
        assert_eq!(other.close(End::Broken, None).await, heard);
    }
}

/// On a way that mixes the packets up the goodbye comes before the first word, if somebody closes the view at once.
#[tokio::test]
async fn a_goodbye_in_place_of_the_first_word_counts() {
    let (seen, looks) = (Mine::new().expect("a key"), Mine::new().expect("a key"));
    let (one, other) = (at("127.0.0.1"), at("127.0.0.1"));
    let to_looks = peer(&other, &looks);
    let crypto = looks.to_answer(seen.public().to_vec()).expect("a config");
    let config = ServerConfig::with_crypto(Arc::new(crypto));
    let endpoint = open(other, Some(config)).expect("a socket");
    let view = async {
        let incoming = endpoint.accept().await.expect("a call");
        let connection = incoming.await.expect("the right key");
        let mut stream = connection.open_uni().await.expect("a stream");
        let _ = stream.reset(End::Closed.number().into());
        std::future::pending().await
    };
    tokio::select! {
        called = timeout(ONE_CALL, call(one, &seen, to_looks, pending())) => {
            assert_eq!(called.expect("at once").err(), Some(End::Closed));
        }
        () = view => {}
    }
}

/// If the first word gets lost, the call is over for both at the same time. The view does not have to wait for its own limit.
#[tokio::test]
async fn a_call_without_a_first_word_is_over_for_the_view_too() {
    let (seen, looks) = (Mine::new().expect("a key"), Mine::new().expect("a key"));
    let (one, other) = (at("127.0.0.1"), at("127.0.0.1"));
    let to_looks = peer(&other, &looks);
    let crypto = looks.to_answer(seen.public().to_vec()).expect("a config");
    let config = ServerConfig::with_crypto(Arc::new(crypto));
    let endpoint = open(other, Some(config)).expect("a socket");
    let view = async {
        let incoming = endpoint.accept().await.expect("a call");
        let connection = incoming.await.expect("the right key");
        // It lets in no other one.
        timeout(ONE_CALL * 2, connection.closed()).await
    };
    tokio::select! {
        _ = call(one, &seen, to_looks, pending()) => panic!("it goes on calling"),
        heard = view => {
            let heard = heard.expect("it hears the end");
            assert!(matches!(heard, ConnectionError::ApplicationClosed(_)), "{heard:?}");
        }
    }
}

/// QUIC tells of a marked packet as of a loss of 0 bytes.
#[test]
fn a_marked_packet_counts_as_a_lost_one() {
    let begin = Instant::now();
    let ends_with = |marks: u64| {
        let mut asks = Asks(Window::new(begin), Arc::default());
        for round in 0..40 {
            let now = begin + Duration::from_millis(60) * round;
            let last = u64::from(round + 1) * 40;
            for number in last - 40..last {
                asks.on_sent(now, 1_400, number);
            }
            for _ in 0..marks {
                asks.on_congestion_event(now, now, false, 0);
            }
            let there = now + Duration::from_millis(20);
            asks.on_end_acks(there, 0, false, Some(last - 1));
        }
        asks.0.bytes(begin)
    };
    let (none, many) = (ends_with(0), ends_with(8));
    assert!(many < none / 2, "{many} and {none} bytes");
}

/// While only the pointer moves, one of 50 small packets is lost by chance. That is 2 of 100 bytes, not 28.
#[test]
fn a_small_lost_packet_counts_as_small() {
    let begin = Instant::now();
    let mut asks = Asks(Window::new(begin), Arc::default());
    let before = asks.0.bytes(begin);
    for number in 0..30_000 {
        let now = begin + Duration::from_millis(8) * number;
        asks.on_sent(now, 60, number.into());
        if number % 50 == 0 {
            asks.on_congestion_event(now, now, false, 60);
        }
        asks.on_end_acks(
            now + Duration::from_millis(5),
            0,
            false,
            Some(number.into()),
        );
    }
    let after = asks.0.bytes(begin + Duration::from_secs(240));
    assert!(after > before / 2, "{after} of {before} bytes");
}

/// QUIC compares what is under way and one packet with it.
#[test]
fn a_goodbye_finds_room_for_one_packet_in_a_full_window() {
    let (now, mut asks) = (
        Instant::now(),
        Asks(Window::new(Instant::now()), Arc::default()),
    );
    let mut under_way = 0;
    let mut send = |asks: &mut Asks| {
        under_way += 1_400;
        asks.on_sent(now, 1_400, under_way / 1_400);
        under_way + 1_400 < asks.window()
    };
    while send(&mut asks) {}
    asks.clone().1.store(true, Ordering::Relaxed);
    assert!(asks.window() > asks.0.bytes(now) + 1_400);
    assert!(!send(&mut asks), "only for one");
}
