// SPDX-License-Identifier: GPL-3.0-only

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
            call(one, &seen, to_looks).await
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
        call(one, &seen, to_looks),
        answer(other, &looks, to_seen, true)
    );
    let (called, answered) = (called.expect("the key"), answered.expect("the key"));
    (called.0, answered.0, again, seen)
}

#[tokio::test]
async fn nobody_comes_in_after_the_first() {
    let (_called, answered, to_looks, seen) = two().await;
    let more = call(at("127.0.0.1"), &seen, to_looks);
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
