// SPDX-License-Identifier: GPL-3.0-only

use std::fs::File;
use std::io::Read as _;

use super::super::pipewire::PointerNow;
use super::*;
use crate::capture::Screen;

/// Both ends of the way to the part that asks.
fn pair() -> (Asks, File) {
    let (ours, its) = UnixStream::pair().expect("a pair");
    ours.set_nonblocking(true).expect("a socket");
    let ours = tokio::net::UnixStream::from_std(ours).expect("a socket");
    (Asks::over(ours), File::from(OwnedFd::from(its)))
}

/// The word with the file, from the end of the part that asks.
async fn hands_over(it: &File, word: Word, file: &OwnedFd) {
    let it = UnixStream::from(OwnedFd::from(it.try_clone().expect("a socket")));
    it.set_nonblocking(true).expect("a socket");
    let (_from, mut to) = tokio::net::UnixStream::from_std(it)
        .expect("a socket")
        .into_split();
    words::hand_over(&mut to, word, file)
        .await
        .expect("it is heard");
    to.forget();
}

#[tokio::test]
async fn all_that_the_other_part_says_arrives() {
    let (mut ours, it) = pair();
    let heard = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&heard);
    let mut tell: Tell = Box::new(move |told| log.lock().expect("a log").push(told));
    let (file, other) = UnixStream::pair().expect("a file");
    words::say(&it, Word::Told(Told::Asks(true)));
    words::say(&it, Word::Told(Told::Token("one".into())));
    words::say(&it, Word::Told(Told::Asks(false)));
    hands_over(&it, Word::Begun(42, Some((1280, 720))), &file.into()).await;
    let never = Box::pin(std::future::pending());
    let (node, logical) = begun(&mut ours, &mut tell, never).await.expect("a yes");
    assert_eq!((node, logical), (42, Some((1280, 720))));
    let told = [
        Told::Asks(true),
        Told::Token("one".into()),
        Told::Asks(false),
    ];
    assert!(*heard.lock().expect("a log") == told);
    // The file is the same one, and comes once.
    (&other).write_all(b"x").expect("it is open");
    let mut read = [0];
    let file = ours.file().expect("a file");
    File::from(file).read_exact(&mut read).expect("it is open");
    assert_eq!(&read, b"x");
    assert!(ours.file().is_err());
    let long = broken("it ".repeat(1000));
    for end in [End::Stopped, End::Locked, End::Gone, long] {
        words::say(&it, Word::Told(Told::Ended(end.clone())));
        assert_eq!(ended(&mut ours).await, Ok(end));
    }
    drop(it);
    assert!(ended(&mut ours).await.is_err());
}

#[tokio::test]
async fn a_word_may_come_in_pieces_and_one_that_nobody_knows_is_an_end() {
    let (mut ours, it) = pair();
    // "It is over", and why: "it".
    let word = [6, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 0, b'i', b't'];
    for byte in word {
        let waits = tokio::time::timeout(Duration::from_millis(1), ours.hear());
        assert!(waits.await.is_err(), "it is not whole");
        (&it).write_all(&[byte]).expect("it is open");
    }
    assert_eq!(ended(&mut ours).await, Ok(broken("it")));
    (&it).write_all(&[11; 15]).expect("it is open");
    (&it).write_all(&[0; 11 * 257]).expect("it is open");
    assert!(ours.hear().await.is_err());
}

#[test]
fn only_a_wish_is_a_wish() {
    let read = |all: &[u8]| words::read_wish(&mut &all[..]).ok();
    for (always, token) in [(false, None), (true, None), (true, Some("one"))] {
        let wish = words::wish(always, token);
        assert_eq!(read(&wish), Some((always, token.map(String::from))));
        assert_eq!(read(&wish[..wish.len() - 1]), None);
    }
    let long = "x".repeat(words::LONGEST_TOKEN + 1);
    assert_eq!(read(&words::wish(true, Some(&long))), Some((true, None)));
    let mut too_long = vec![1, 1, 16];
    too_long.extend(long.bytes());
    for wrong in [&[2, 0, 0][..], &[1, 1, 0, 0xff], &too_long] {
        assert_eq!(read(wrong), None);
    }
}

/// Then the other part hears it, and what that still says arrives, but no picture.
#[tokio::test]
async fn a_token_arrives_after_the_end() {
    let (mut ours, it) = pair();
    let (heard, mut hears) = tokio::sync::mpsc::unbounded_channel();
    let mut tell: Tell = Box::new(move |told| heard.send(told).expect("it is heard"));
    let begins = begun(&mut ours, &mut tell, Box::pin(async {}));
    let other = async {
        let hears = UnixStream::from(OwnedFd::from(it.try_clone().expect("a socket")));
        let limit = Some(Duration::from_secs(5));
        hears.set_read_timeout(limit).expect("a socket");
        let said = tokio::task::spawn_blocking(move || std::io::read_to_string(hears));
        let said = said.await.expect("it runs").expect("the end");
        assert_eq!(said, "\n");
        words::say(&it, Word::Told(Told::Token("new".into())));
        let (file, _other) = UnixStream::pair().expect("a file");
        hands_over(&it, Word::Begun(42, None), &file.into()).await;
        drop(it);
    };
    let (begun, ()) = tokio::join!(begins, other);
    assert!(begun.is_err());
    assert!(hears.recv().await == Some(Told::Token("new".into())));
}

#[tokio::test]
async fn a_no_and_a_part_that_has_gone_are_no_yes() {
    for (why, wanted) in [
        (Some(NotOpen::SaidNo), "SaidNo"),
        (Some(NotOpen::Locked), "Locked"),
        (Some(NotOpen::NotThere("it".into())), "NotThere(\"it\")"),
        (None, "NotThere("),
    ] {
        let (mut ours, it) = pair();
        if let Some(why) = why {
            words::say(&it, Word::Refused(why));
        }
        // Both ways, also when it has gone before it was asked.
        let mut tell: Tell = Box::new(|_| {});
        let begins = begun(&mut ours, &mut tell, Box::pin(std::future::pending()));
        let gone = async { drop(it) };
        let (begun, ()) = tokio::join!(begins, gone);
        let why = format!("{:?}", begun.expect_err("no picture"));
        assert!(why.starts_with(wanted), "{why}");
    }
}

#[test]
fn a_stop_and_the_end_of_pipewire_are_two_things() {
    let (ours, theirs) = std::os::unix::net::UnixStream::pair().expect("a connection");
    let ours = OwnedFd::from(ours);
    assert!(!has_hung_up(&ours));
    drop(theirs);
    assert!(has_hung_up(&ours));
}

#[test]
fn the_scale_is_in_120ths() {
    for (width, logical, wanted) in [
        (1280, Some((1280, 720)), 120),
        (1280, Some((1024, 576)), 150),
        (1280, Some((848, 477)), 181),
        (3840, Some((1920, 1080)), 240),
        (1280, None, 120),
        (1280, Some((0, 0)), 120),
        (1280, Some((-5, 7)), 120),
        (u16::MAX, Some((1, 1)), 1200),
        (1, Some((i32::MAX, 1)), 1),
    ] {
        assert_eq!(scale(width, logical), wanted, "{width} {logical:?}");
    }
}

#[test]
fn a_turned_display_is_known_by_its_sides() {
    for (width, height, logical, wanted) in [
        (1920, 1080, Some((1920, 1080)), false),
        (1280, 720, Some((848, 477)), false),
        (720, 1280, Some((720, 1280)), false),
        (1920, 1080, Some((1080, 1920)), true),
        (1920, 1080, None, false),
        (u16::MAX, u16::MAX, Some((i32::MIN, i32::MAX)), true),
    ] {
        assert_eq!(is_squeezed(width, height, logical), wanted, "{logical:?}");
    }
}

const SMALL: Size = Size {
    width: 9,
    height: 5,
};

fn looks(shared: &Arc<Shared>) -> Portal {
    Portal {
        shared: Arc::clone(shared),
        here: None,
        copy: Vec::new(),
        changes: Vec::new(),
        logical: None,
        scale: None,
        thread: None,
    }
}

#[test]
fn all_that_changed_since_the_last_fetch_counts() {
    let shared = Arc::new(Shared::new().expect("a bell"));
    let mut portal = looks(&shared);
    let mut fetch = |all: Vec<New>| {
        portal.want_picture();
        for new in all {
            shared.lock().take(new);
        }
        portal.grab().expect("a picture").1.to_vec()
    };
    let rect = |x, width| Rect {
        x,
        y: 0,
        width,
        height: 5,
    };
    let new = |x| New::black(0, SMALL, Some(vec![rect(x, 1)]));
    assert_eq!(fetch(vec![new(1)]), [rect(0, 9)], "the first is all new");
    assert_eq!(fetch(vec![new(1), new(2)]), [rect(1, 1), rect(2, 1)]);
    assert_eq!(fetch(vec![new(3)]), [rect(3, 1)]);
    let unknown = New::black(0, SMALL, None);
    assert_eq!(fetch(vec![new(1), unknown, new(2)]), [rect(0, 9)]);
    let small = Size { width: 8, ..SMALL };
    let small = New::black(0, small, Some(vec![rect(1, 1)]));
    assert_eq!(fetch(vec![new(1), small]), [rect(0, 8)]);
}

fn unfetched(at: Instant) -> Now {
    Now {
        at,
        is_paused: false,
        has_news: true,
    }
}

#[test]
fn a_picture_that_is_fetched_too_late_comes_again() {
    let shared = Arc::new(Shared::new().expect("a bell"));
    let mut portal = looks(&shared);
    shared.lock().take(New::black(0, SMALL, None));
    assert!(portal.news().expect("news").picture);
    // As `run` does it when nobody comes.
    let pause = || {
        let mut state = shared.lock();
        state.waits = None;
        state.switch.turn(&unfetched(Instant::now() + NOBODY));
        assert!(!state.switch.is_wanted());
    };
    pause();
    let desktop = thread::spawn({
        let shared = Arc::clone(&shared);
        move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .build();
            let woken = async {
                tokio::time::timeout(Duration::from_secs(5), shared.wake.notified()).await
            };
            if runtime.expect("it").block_on(woken).is_ok() {
                let mut new = New::black(1, SMALL, None);
                new.pointer = Some(PointerNow {
                    place: Some((3, 2)),
                    shape: None,
                });
                shared.lock().take(new);
            } else {
                // So that the test fails and does not wait for ever.
                shared.lock().end = Some(broken("nobody has woken the desktop"));
            }
            shared.bell.ring();
        }
    });
    let fetched = portal.grab().map(|_| ());
    assert_eq!(fetched, Ok(()));
    assert!(shared.lock().switch.is_wanted());
    desktop.join().expect("no panic");
    let rings = shared.bell.silence();
    assert!(rings, "who sleeps now has to hear of the pointer");
    assert!(portal.news().expect("news").pointer);
    // Whoever asks for anything looks. Otherwise who comes too late and then sleeps would sleep for ever.
    pause();
    assert!(portal.news().is_ok());
    assert!(shared.lock().switch.is_wanted());
    pause();
    assert!(portal.pointer().is_ok());
    assert!(shared.lock().switch.is_wanted());
}

#[test]
fn after_one_that_was_lost_or_will_be_all_is_new() {
    let all = [Rect {
        x: 0,
        y: 0,
        width: 9,
        height: 5,
    }];
    for (is_one_lost, is_next_lost) in [(false, false), (true, false), (false, true)] {
        let shared = Arc::new(Shared::new().expect("a bell"));
        let mut portal = looks(&shared);
        let mut now = Instant::now();
        let mut comes = |is_one_lost, is_next_lost, now| {
            let part = Rect { width: 1, ..all[0] };
            let new = New {
                is_one_lost,
                is_next_lost,
                ..New::black(0, SMALL, Some(vec![part]))
            };
            shared.lock().came(new, now);
            portal.want_picture();
            portal.grab().expect("a picture").1 == all
        };
        assert!(comes(false, false, now), "the first one");
        assert_eq!(comes(is_one_lost, is_next_lost, now), is_one_lost);
        // The desktop draws anew where the next one will be lost.
        now += Duration::from_millis(300);
        let tell = shared.lock().turn(false, now).tell;
        assert_eq!(tell, is_next_lost.then_some(false));
    }
}

#[test]
fn after_a_pause_the_picture_is_old_and_the_place_of_the_pointer_is_not() {
    let shared = Arc::new(Shared::new().expect("a bell"));
    let mut portal = looks(&shared);
    let mut new = New::black(0, SMALL, None);
    new.pointer = Some(PointerNow {
        place: Some((3, 2)),
        shape: None,
    });
    let now = Instant::now();
    shared.lock().came(new, now);
    assert_eq!(
        shared.lock().turn(false, now + NOBODY * 2).tell,
        Some(false)
    );
    assert_eq!(shared.lock().done.len(), 1);
    let news = portal.news().expect("news");
    assert_eq!((news.picture, news.pointer), (false, true));
    assert_eq!(portal.pointer().expect("it").place, Some((3, 2)));
}

#[test]
fn who_is_slow_gets_a_copy_and_keeps_no_buffer() {
    let shared = Arc::new(Shared::new().expect("a bell"));
    let mut portal = looks(&shared);
    let is_back = || std::mem::take(&mut shared.lock().done).len();
    let begun = Instant::now();
    let comes = |is_next_lost| {
        let new = New::black(0, SMALL, None);
        let came = Came {
            is_picture: true,
            is_one_lost: false,
            is_next_lost,
        };
        let mut state = shared.lock();
        state.switch.came(&came, begun);
        state.take(new);
    };
    comes(false);
    assert!(portal.grab().is_ok());
    assert_eq!(is_back(), 0);
    comes(true);
    assert!(portal.grab().is_ok());
    assert_eq!(is_back(), 1, "only the one before it");
    // The desktop is told to stop for a moment, as the next one may be lost.
    let now = Now {
        at: begun + NOBODY,
        is_paused: false,
        has_news: false,
    };
    assert_eq!(shared.lock().switch.turn(&now).tell, Some(false));
    for back in [2, 1] {
        comes(false);
        portal.copy.clear();
        assert!(portal.grab().is_ok());
        assert_eq!(portal.copy, [0; 180]);
        assert_eq!(
            is_back(),
            back,
            "that one, too, and at first the one before it"
        );
        assert!(portal.grab().is_ok(), "the same one again");
        portal.want_picture();
        assert_eq!(is_back(), 0);
    }
    shared.lock().switch = Switch::new(begun);
    comes(false);
    assert!(portal.grab().is_ok());
    assert_eq!((is_back(), portal.copy.capacity()), (0, 0), "slow no more");
}

#[test]
fn nothing_comes_after_the_end() {
    let shared = Arc::new(Shared::new().expect("a bell"));
    let mut portal = looks(&shared);
    shared.lock().take(New::black(0, SMALL, None));
    assert!(portal.grab().is_ok());
    shared.lock().take(New::black(1, SMALL, None));
    shared.lock().end = Some(End::Locked);
    for _ in 0..2 {
        assert!(matches!(portal.news(), Err(End::Locked)));
        assert!(matches!(portal.grab(), Err(End::Locked)));
        assert!(matches!(portal.pointer(), Err(End::Locked)));
        portal.want_picture();
    }
}

#[test]
fn who_sleeps_until_the_bell_rings_is_not_nobody() {
    let shared = Shared::new().expect("a bell");
    let mut state = shared.lock();
    let long_ago = Instant::now().checked_sub(NOBODY * 9).expect("a time");
    state.switch = Switch::new(long_ago);
    state.take(New::black(0, SMALL, None));
    state.switch.turn(&unfetched(Instant::now()));
    assert!(state.switch.is_wanted(), "it counts from the first one");
    state.switch = Switch::new(long_ago);
    state.take(New::black(1, SMALL, None));
    state.switch.turn(&unfetched(Instant::now()));
    assert!(!state.switch.is_wanted(), "and not from the others");
}

/// Otherwise a hidden view would have the desktop draw for nobody.
#[test]
fn to_heed_is_not_to_look() {
    let shared = Arc::new(Shared::new().expect("a bell"));
    let mut screen = Screen::Portal(looks(&shared));
    shared.lock().take(New::black(0, SMALL, None));
    let later = Instant::now() + NOBODY;
    shared.lock().switch.turn(&unfetched(later));
    assert!(screen.heed().is_ok());
    assert!(!shared.lock().switch.is_wanted());
    shared.lock().end = Some(End::Locked);
    assert_eq!(screen.heed(), Err(End::Locked));
}
