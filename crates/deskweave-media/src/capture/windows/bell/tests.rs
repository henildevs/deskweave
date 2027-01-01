// SPDX-License-Identifier: GPL-3.0-only

//! What it makes of the reports. Some of them no machine of the tests gives: a part that moved, a report without places, a
//! pointer that the graphics card draws.

use windows::Win32::Graphics::Dxgi::Common::DXGI_MODE_ROTATION_IDENTITY;

use super::*;

const TOLD: i64 = 1_000_000_000;

/// One that has heard everything until now.
fn bell() -> Bell {
    let mut bell = Bell::with(None);
    bell.deaf_until = None;
    bell
}

fn part(n: i32) -> RECT {
    RECT {
        left: n,
        top: 2 * n,
        right: n + 5,
        bottom: 2 * n + 7,
    }
}

fn all(parts: &[i32]) -> Option<Vec<RectInt32>> {
    let area = |n: &i32| RectInt32 {
        X: *n,
        Y: 2 * n,
        Width: 5,
        Height: 7,
    };
    Some(parts.iter().map(area).collect())
}

#[test]
fn a_part_counts_until_a_newer_picture_has_it() {
    let mut bell = bell();
    let moved = DXGI_OUTDUPL_MOVE_RECT {
        DestinationRect: part(1),
        ..DXGI_OUTDUPL_MOVE_RECT::default()
    };
    bell.changed(TOLD, &[moved], &[part(2), part(2)]);
    assert_eq!(bell.pick(TOLD - 1), all(&[1, 2]));
    bell.changed(TOLD + 1, &[], &[part(3)]);
    // However long ago it was: this one can be from before the change.
    assert_eq!(bell.pick(TOLD + NEAR - 1), all(&[1, 2, 3]));
    assert_eq!(bell.pick(TOLD + NEAR + 1), all(&[1, 2, 3]));
    assert_eq!(bell.pick(TOLD + NEAR + 2), all(&[]));
}

#[test]
fn the_pointer_changes_two_places() {
    let mut bell = bell();
    bell.pointed(TOLD, part(1));
    assert!(bell.pick(TOLD + NEAR).is_some());
    bell.pointed(2 * TOLD, part(2));
    assert_eq!(bell.pick(2 * TOLD), all(&[1, 2]));
}

#[test]
fn whoever_does_not_know_where_compares_everything() {
    let mut nowhere = bell();
    nowhere.changed(TOLD, &[], &[]);
    let mut too_many = bell();
    for n in 0..=MANY {
        too_many.changed(TOLD, &[], &[part(n as i32)]);
    }
    let mut new = Bell::with(None);
    let begun = new.deaf_until.expect("it has heard nothing yet");
    for (bell, since) in [
        (&mut nowhere, TOLD),
        (&mut too_many, TOLD),
        (&mut new, begun),
    ] {
        assert_eq!(bell.pick(since - 1), None);
        assert_eq!(bell.pick(since + NEAR), None);
        assert_eq!(bell.pick(since + NEAR + 1), all(&[]));
    }
}

#[test]
fn it_counts_the_reports_that_name_much() {
    let mut bell = bell();
    // One part has 35 dots. A quarter is 40.
    bell.shown = (16, 10);
    bell.changed(TOLD, &[], &[part(1), part(2)]);
    bell.changed(TOLD, &[], &[part(1), part(2)]);
    for _ in 0..5 {
        bell.pick(TOLD);
    }
    assert_eq!(bell.large, 2, "however many pictures it is in");
    bell.pause = LONGEST;
    // A pointer that moves says nothing about it.
    bell.pointed(TOLD, part(3));
    assert_eq!((bell.large, bell.pause), (2, LONGEST));
    bell.changed(TOLD, &[], &[part(1)]);
    assert_eq!((bell.large, bell.pause), (0, TRY_AGAIN));
}

/// Pictures and reports at made-up times, in ms: how long until it knows that pictures come by themselves.
fn known_after(pictures: impl Fn(u64) -> bool, reports: impl Fn(u64) -> bool) -> Option<u64> {
    let (mut bell, begin) = (bell(), Instant::now());
    bell.since = begin;
    (0..60_000).find(|at| {
        if reports(*at) {
            bell.report_came(1);
        }
        if pictures(*at) {
            bell.picture_came(begin + Duration::from_millis(*at));
        }
        bell.is_steady
    })
}

#[test]
fn it_knows_who_sends_pictures_by_itself() {
    // One each 21 ms, whatever happens.
    let by_itself = |at: u64| at.is_multiple_of(21);
    let rest = known_after(by_itself, |_| false).expect("at rest");
    let cursor = known_after(by_itself, |at| at % 530 == 5).expect("a cursor blinks");
    let types = known_after(by_itself, |at| at % 90 == 5).expect("somebody types");
    assert!(
        rest < 700 && cursor < 800 && types < 1500,
        "{rest}, {cursor}, {types} ms"
    );
    // For 5 seconds something changes all the time.
    let busy =
        known_after(by_itself, |at| at < 5000 && at.is_multiple_of(16)).expect("then a rest");
    assert!((5000..6400).contains(&busy), "{busy} ms");
    // A few without a report are no proof, however long it goes on.
    assert_eq!(known_after(|at| at.is_multiple_of(100), |_| false), None);
    // A pointer that the graphics card draws: two pictures for each report.
    let pointer = |at: u64| at.is_multiple_of(25);
    assert_eq!(known_after(pointer, |at| at.is_multiple_of(50)), None);
    // One for each change, at once, and the report of it comes late.
    for each in [16, 21, 90, 530] {
        for late in [0, 5, 50, 300, 450] {
            // Each time after a rest, too: then the first reports are missing for long.
            let is_change = |at: u64| at % 5000 > 1000 && at.is_multiple_of(each);
            let known = known_after(is_change, |at| at >= late && is_change(at - late));
            assert_eq!(known, None, "a change each {each} ms, told {late} ms late");
        }
    }
}

#[test]
fn what_a_turned_display_tells_is_named_as_it_is_seen() {
    // The first dots of the second row, on a display that is 8 wide and 4 high before it is turned.
    let told = RECT {
        left: 0,
        top: 1,
        right: 3,
        bottom: 2,
    };
    for (turned, shown, seen) in [
        (DXGI_MODE_ROTATION_IDENTITY, (8, 4), (0, 1, 3, 2)),
        (DXGI_MODE_ROTATION_ROTATE90, (4, 8), (2, 0, 3, 3)),
        (DXGI_MODE_ROTATION_ROTATE180, (8, 4), (5, 2, 8, 3)),
        (DXGI_MODE_ROTATION_ROTATE270, (4, 8), (1, 5, 2, 8)),
    ] {
        let is = upright(told, shown, turned);
        assert_eq!((is.left, is.top, is.right, is.bottom), seen, "{turned:?}");
    }
}

#[test]
fn on_a_turned_display_each_place_is_turned() {
    let seen = |n: i32| RectInt32 {
        X: 95 - n,
        Y: 193 - 2 * n,
        Width: 5,
        Height: 7,
    };
    let mut bell = bell();
    (bell.shown, bell.turned) = ((100, 200), DXGI_MODE_ROTATION_ROTATE180);
    let moved = DXGI_OUTDUPL_MOVE_RECT {
        DestinationRect: part(1),
        ..DXGI_OUTDUPL_MOVE_RECT::default()
    };
    bell.changed(TOLD, &[moved], &[part(2)]);
    assert_eq!(bell.pick(TOLD + NEAR), Some(vec![seen(1), seen(2)]));
    // Nobody knows which one it means, so both count.
    bell.pointed(2 * TOLD, part(3));
    let all = bell.pick(2 * TOLD).expect("it heard everything");
    let told = RectInt32 {
        X: 3,
        Y: 6,
        Width: 5,
        Height: 7,
    };
    assert!(all.contains(&told) && all.contains(&seen(3)), "{all:?}");
}
