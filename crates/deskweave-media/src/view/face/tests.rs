// SPDX-License-Identifier: GPL-3.0-only

use deskweave_core::screen_line::{Word, base64};

use std::sync::LazyLock;

use super::*;

const WIDTH: i32 = 600;
const HEIGHT: i32 = 400;

/// Each word is one block in the full colour.
fn words() -> Words {
    let word = |width: u32| Word {
        width,
        height: 12,
        dots: base64(&vec![0xff; (width.div_ceil(2) * 12) as usize]),
    };
    let each = WORDS.iter().enumerate();
    each.map(|(n, name)| ((*name).to_owned(), word(30 + n as u32)))
        .collect()
}

pub fn face() -> Face {
    Face::new("coral", 1.0, &words()).expect("it is good")
}

fn scene() -> Scene {
    Scene {
        width: WIDTH,
        height: HEIGHT,
        has_bar: true,
        says: "looking",
        ..Scene::default()
    }
}

/// Each dot has its own colour.
fn picture(width: u16, height: u16) -> Picture {
    Picture {
        width,
        height,
        scale: 120,
        pixels: (0..u32::from(width) * u32::from(height)).collect(),
    }
}

fn all_of(scene: &Scene) -> Area {
    Area {
        x: 0,
        y: 0,
        width: scene.width,
        height: scene.height,
    }
}

fn drawn(scene: &Scene, picture: Option<&Picture>) -> impl Fn(i32, i32) -> u32 + use<> {
    let mut dots = vec![0xffff_ffff; (scene.width * scene.height) as usize];
    // Making one takes longer than drawing with it.
    static FACE: LazyLock<Face> = LazyLock::new(face);
    FACE.draw(scene, picture, &mut dots, all_of(scene));
    let width = scene.width;
    move |x, y| dots[(y * width + x) as usize]
}

#[test]
fn a_small_picture_stands_in_the_middle_dot_for_dot() {
    let small = picture(100, 52);
    let at = drawn(&scene(), Some(&small));
    let (left, top) = (250, 48 + 150);
    for (x, y) in [(0, 0), (99, 0), (0, 51), (99, 51), (37, 20)] {
        assert_eq!(at(left + x, top + y), (y * 100 + x) as u32, "{x}, {y}");
    }
    for (x, y) in [
        (left - 1, top),
        (left + 100, top),
        (left, top - 1),
        (left, top + 52),
    ] {
        assert_eq!(at(x, y), GROUND[0], "{x}, {y}");
    }
}

#[test]
fn a_large_picture_can_be_moved_to_its_edges_and_not_beyond() {
    let large = picture(1000, 1000);
    let mut scene = scene();
    assert_eq!(drawn(&scene, Some(&large))(0, 48), 0);
    let face = face();
    face.move_by(&mut scene, &large, (10, 20));
    assert_eq!(drawn(&scene, Some(&large))(0, 48), 20 * 1000 + 10);
    face.move_by(&mut scene, &large, (5000, 5000));
    assert_eq!(drawn(&scene, Some(&large))(WIDTH - 1, HEIGHT - 1), 999_999);
    // And back at once: what went too far does not count.
    face.move_by(&mut scene, &large, (-1, 0));
    assert_eq!(drawn(&scene, Some(&large))(WIDTH - 1, HEIGHT - 1), 999_998);
    // The view becomes larger than the picture.
    (scene.width, scene.height) = (1100, 1200);
    assert_eq!(drawn(&scene, Some(&large))(50, 48 + 76), 0);
}

#[test]
fn the_bar_has_the_colour_and_its_buttons() {
    let mut scene = scene();
    let at = drawn(&scene, None);
    assert_eq!(at(0, 0), 0xea_7f5f);
    assert_eq!(at(0, 48), GROUND[0]);
    // The name, in the colour of the letters.
    assert_eq!(at(18, 24), 0x2b_0c04);
    let face = face();
    let close = face.button(&scene, Button::Close);
    assert_eq!(close.x + close.width, WIDTH - 8);
    let middle = (close.x + close.width / 2, close.y + close.height / 2);
    assert_eq!(at(middle.0, middle.1), 0x2b_0c04);
    assert_eq!(face.hit(&scene, middle), Some(Button::Close));
    assert_eq!(face.hit(&scene, (close.x - 1, middle.1)), None);
    // Its corner is round.
    assert_eq!(at(close.x, close.y), 0xea_7f5f);
    // The ring says which one has the keys.
    let ring = (close.x - 1, middle.1);
    assert_eq!(at(ring.0, ring.1), 0xea_7f5f);
    scene.focus = Some(Button::Close);
    assert_eq!(drawn(&scene, None)(ring.0, ring.1), 0x2b_0c04);
    scene.is_dark = true;
    assert_eq!(drawn(&scene, None)(0, 0), 0x8a_3a25);
    assert_eq!(drawn(&scene, None)(18, 24), 0xff_e6dd);
}

/// It has no words, so it is drawn here.
#[test]
fn the_sign_for_full_screen_turns_around() {
    let mut scene = scene();
    for (is_full, corner, other) in [(false, 3, 6), (true, 6, 3)] {
        scene.is_full = is_full;
        let area = face().button(&scene, Button::FullScreen);
        let start = (
            area.x + (area.width - 18) / 2,
            area.y + (area.height - 18) / 2,
        );
        let at = drawn(&scene, None);
        let ground = at(area.x + 5, area.y + 16);
        for (x, y) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
            // The same in each of the four corners.
            let dot = |from: i32| {
                let one = |start, is| start + if is == 0 { from } else { 17 - from };
                at(one(start.0, x), one(start.1, y))
            };
            assert_ne!(dot(corner), ground, "{is_full}");
            assert_eq!(dot(other), ground, "{is_full}");
        }
        assert_eq!(at(start.0 + 9, start.1 + 9), ground);
    }
}

#[test]
fn full_screen_belongs_to_the_picture() {
    let same = picture(WIDTH as u16, HEIGHT as u16);
    let mut scene = scene();
    scene.is_full = true;
    scene.has_bar = false;
    let at = drawn(&scene, Some(&same));
    assert_eq!((at(0, 0), at(5, 1)), (0, WIDTH as u32 + 5));
    assert_eq!(face().hit(&scene, (WIDTH - 20, 24)), None);
    // The bar lies on the picture, which stays where it is.
    scene.has_bar = true;
    let at = drawn(&scene, Some(&same));
    assert_eq!((at(0, 0), at(0, 48)), (0xea_7f5f, 48 * WIDTH as u32));
}

#[test]
fn an_old_picture_is_dark_and_has_a_card() {
    let mut white = picture(WIDTH as u16, HEIGHT as u16);
    white.pixels.fill(0xff_ffff);
    let mut scene = scene();
    scene.card = Some("silent");
    let at = drawn(&scene, Some(&white));
    assert_eq!(at(2, HEIGHT - 2), 0xb7_b7b7);
    let middle = (WIDTH / 2, 48 + (HEIGHT - 48) / 2);
    assert_eq!(at(middle.0, middle.1), INK[0]);
    assert_eq!(at(middle.0, middle.1 - 20), CARD[0]);
    // The bar still says who it is, and can close it.
    assert_eq!(at(0, 0), 0xea_7f5f);
}

/// However small the view is, and wherever the parts then lie.
#[test]
fn no_size_is_too_small() {
    let large = picture(300, 300);
    for width in (0..200).step_by(7) {
        for height in 0..60 {
            for is_full in [false, true] {
                let scene = Scene {
                    width,
                    height,
                    is_full,
                    card: Some("waiting"),
                    focus: Some(Button::FullScreen),
                    from: (1000, -1000),
                    ..scene()
                };
                let _ = (drawn(&scene, Some(&large)), drawn(&scene, None));
            }
        }
    }
}

#[test]
fn a_strange_first_line_is_refused() {
    let new = |scale, words: &Words| Face::new("coral", scale, words).err();
    for scale in [0.0, -1.0, 100.0, f64::NAN, f64::INFINITY] {
        assert_eq!(new(scale, &words()), Some(End::NoView));
    }
    // The service hands the words on without a look at them.
    let whole = words();
    let wrong = |change: fn(&mut Words)| {
        let mut words = whole.clone();
        change(&mut words);
        assert_eq!(new(1.0, &words), Some(End::NoView));
    };
    fn close(words: &mut Words) -> &mut Word {
        words.get_mut("close").expect("it is there")
    }
    wrong(|w| drop(w.remove("close")));
    wrong(|w| drop(w.insert("other".to_owned(), w["close"].clone())));
    wrong(|w| close(w).width = 0);
    wrong(|w| close(w).width += 2);
    wrong(|w| close(w).height = 0);
    wrong(|w| (close(w).width, close(w).height) = (u32::MAX, u32::MAX));
    wrong(|w| (close(w).width, close(w).height) = (2001, 1));
    wrong(|w| close(w).dots.clear());
    wrong(|w| close(w).dots.replace_range(..1, "?"));
    wrong(|w| close(w).dots.push_str("AAAA"));
    // As long as it should be, but with a byte less.
    wrong(|w| {
        close(w).dots.pop();
        close(w).dots.push('=');
    });
    // An unknown colour is only an older or a newer Weave.
    assert!(Face::new("pink", 1.0, &words()).is_ok());
}

/// The largest words that are allowed, in views of every size.
#[test]
fn words_that_are_too_long_stay_inside() {
    let large = Word {
        width: 2000,
        height: 220,
        dots: base64(&vec![0xff; 1000 * 220]),
    };
    let words = WORDS.iter().map(|name| ((*name).to_owned(), large.clone()));
    let face = Face::new("coral", 8.0, &words.collect()).expect("it is allowed");
    for (width, height) in [(1, 1), (420, 240), (2500, 300)] {
        let mut dots = vec![0; (width * height) as usize];
        let scene = Scene {
            width,
            height,
            card: Some("silent"),
            focus: Some(Button::Close),
            ..scene()
        };
        face.draw(&scene, Some(&picture(300, 300)), &mut dots, all_of(&scene));
    }
}

#[test]
fn the_other_pointer_lies_on_the_picture_and_nowhere_else() {
    let mut white = picture(100, 52);
    white.pixels.fill(0xff_ffff);
    let mut scene = scene();
    // Black, half black, nothing, and more colour than there can be.
    scene.shape = Some(Rc::new(Shape {
        width: 2,
        height: 2,
        hot_x: 1,
        hot_y: 1,
        pixels: vec![0xff00_0000, 0x8000_0000, 0, 0x00ff_00ff],
    }));
    let (left, top) = (250, 48 + 150);
    scene.pointer = Some((11, 21));
    let at = drawn(&scene, Some(&white));
    let seen = [(10, 20), (11, 20), (10, 21), (11, 21)].map(|(x, y)| at(left + x, top + y));
    assert_eq!(seen, [0, 0x7f_7f7f, 0xff_ffff, 0xff_ffff]);
    // At each edge it is cut off, and far away it is not there.
    let shape = scene.shape.as_mut().and_then(Rc::get_mut);
    shape.expect("it is there").pixels = vec![0xff00_0000; 4];
    for (x, y) in [
        (0, 0),
        (99, 51),
        (100, 52),
        (0, 52),
        (100, 0),
        (65535, 65535),
    ] {
        scene.pointer = Some((x, y));
        let at = drawn(&scene, Some(&white));
        for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
            let (x, y) = (i32::from(x) - dx, i32::from(y) - dy);
            let is_inside = (0..100).contains(&x) && (0..52).contains(&y);
            if x < 200 {
                let seen = at(left + x, top + y);
                assert_eq!(seen, if is_inside { 0 } else { GROUND[0] }, "{x} {y}");
            }
        }
    }
    scene.pointer = None;
    let at = drawn(&scene, Some(&white));
    assert_eq!(at(left + 10, top + 20), 0xff_ffff);
}

/// Whatever its size, its place and that of the picture: it is on the picture, or nowhere.
#[test]
fn the_other_pointer_never_leaves_the_picture() {
    const ITS: u32 = 0x12_3456;
    let sizes = [(1, 1), (100, 60), (601, 401), (1000, 1000)];
    let sizes = sizes.map(|(width, height)| Picture {
        pixels: vec![0; usize::from(width) * usize::from(height)],
        ..picture(width, height)
    });
    let places = [
        (0, 0),
        (3, 3),
        (500, 500),
        (999, 0),
        (0, 999),
        (u16::MAX, u16::MAX),
    ];
    let mut seen = 0;
    for picture in &sizes {
        for (width, height) in [(1, 1), (30, 200), (WIDTH, HEIGHT)] {
            for from in [(0, 0), (30, 30), (5000, 5000)] {
                for (side, hot) in [(1, 0), (24, 0), (24, 23), (384, 0), (384, 383)] {
                    for at in places {
                        let shape = Shape {
                            width: side,
                            height: side,
                            hot_x: hot,
                            hot_y: hot,
                            pixels: vec![0xff00_0000 | ITS; usize::from(side).pow(2)],
                        };
                        let scene = Scene {
                            from,
                            pointer: Some(at),
                            shape: Some(Rc::new(shape)),
                            width,
                            height,
                            ..scene()
                        };
                        let dot = drawn(&scene, Some(picture));
                        let area = face().place(&scene, picture).0;
                        for (x, y) in (0..height).flat_map(|y| (0..width).map(move |x| (x, y))) {
                            if dot(x, y) == ITS {
                                assert!(area.has((x, y)), "{x}, {y} at {at:?} from {from:?}");
                                seen += 1;
                            }
                        }
                    }
                }
            }
        }
    }
    assert!(seen > 10_000, "{seen}");
}

/// Always the same numbers, in no order.
pub struct Dice(pub u32);

impl Dice {
    pub fn below(&mut self, most: i32) -> i32 {
        self.0 = self.0.wrapping_mul(0x9e37_79b1).wrapping_add(0x7f4a_7c15);
        ((self.0 >> 8) % most as u32) as i32
    }

    pub fn one<T: Copy>(&mut self, of: &[T]) -> T {
        of[self.below(of.len() as i32) as usize]
    }
}

/// Another scene, as the next moment could have it.
fn next(scene: &mut Scene, dice: &mut Dice) {
    match dice.below(12) {
        0 if dice.below(2) == 0 => {
            scene.screens = dice.one(&[None, Some((1, 2)), Some((2, 2)), Some((4, 9))]);
        }
        0 => scene.hover = dice.one(&[None, Some(Button::Close), Some(Button::Size)]),
        1 => scene.focus = dice.one(&[None, Some(Button::Close), Some(Button::Size)]),
        2 => scene.has_bar = !scene.is_full || dice.below(2) == 0,
        3 => scene.says = dice.one(&["", "looking", "slow", "not_here"]),
        4 => scene.card = dice.one(&[None, None, None, Some("silent")]),
        5 => scene.has_sizes = !scene.has_sizes,
        6 => scene.is_one = !scene.is_one,
        7 if dice.below(4) == 0 => {
            scene.is_full = !scene.is_full;
            scene.has_bar = true;
        }
        8 => {
            let side = dice.one(&[1, 5, 24]);
            scene.shape = Some(Rc::new(Shape {
                width: side,
                height: side,
                hot_x: side / 2,
                hot_y: 0,
                pixels: vec![0x8040_2010; usize::from(side).pow(2)],
            }));
        }
        9 => scene.from = (dice.below(300), dice.below(300)),
        _ => {
            let place = |most, dice: &mut Dice| dice.below(most) as u16;
            let at = (place(720, dice), place(520, dice));
            scene.pointer = dice.one(&[Some(at), Some(at), Some(at), None]);
        }
    }
}

/// The view draws only what is new, and it looks as if all of it were drawn each time. Not longer: other tests beside it
/// count what a slow computer does in some seconds.
#[test]
fn a_part_that_changes_is_never_forgotten() {
    let face = face();
    for (seed, size) in [(1, (100, 60)), (2, (600, 352)), (3, (700, 500))] {
        let mut dice = Dice(seed);
        let mut picture = picture(size.0, size.1);
        let mut scene = scene();
        let mut dots = vec![0; (WIDTH * HEIGHT) as usize];
        face.draw(&scene, Some(&picture), &mut dots, all_of(&scene));
        let (mut parts, mut wholes) = (0, 0);
        for turn in 0..100 {
            let old = scene.clone();
            next(&mut scene, &mut dice);
            let (width, height) = (picture.width, picture.height);
            let size = Some((width, height));
            let mut areas = face.changed((&old, size), &scene, Some(&picture));
            if dice.below(3) == 0 {
                // A tile of the picture is new.
                let (x, y) = (dice.below(width.into()), dice.below(50));
                let width = i32::from(picture.width);
                let part = Area {
                    x,
                    y,
                    width: (width - x).min(64),
                    height: 9,
                };
                for y in y..y + 9 {
                    let start = (y * width + x) as usize;
                    picture.pixels[start..start + part.width as usize].fill(turn);
                }
                if let Some(areas) = &mut areas {
                    areas.push(face.on_view(&scene, &picture, part));
                }
            }
            match areas {
                Some(areas) => {
                    parts += 1;
                    for area in areas {
                        face.draw(&scene, Some(&picture), &mut dots, area);
                    }
                }
                None => {
                    wholes += 1;
                    face.draw(&scene, Some(&picture), &mut dots, all_of(&scene));
                }
            }
            let should = drawn(&scene, Some(&picture));
            let wrong = (0..WIDTH * HEIGHT).find(|at| {
                let (x, y) = (at % WIDTH, at / WIDTH);
                dots[*at as usize] != should(x, y)
            });
            assert_eq!(wrong, None, "turn {turn} with {seed}");
        }
        assert!(parts > 2 * wholes, "{parts} parts, {wholes} wholes");
    }
}

#[test]
fn nothing_outside_of_the_area_is_touched() {
    const NOT_OURS: u32 = 0xdead_beef;
    let (face, picture) = (face(), picture(700, 500));
    let mut dice = Dice(7);
    let mut scene = scene();
    scene.card = Some("silent");
    scene.has_sizes = true;
    for _ in 0..200 {
        next(&mut scene, &mut dice);
        let (x, y) = (dice.below(WIDTH + 40) - 20, dice.below(HEIGHT + 40) - 20);
        let area = Area {
            x,
            y,
            width: dice.below(90),
            height: dice.below(90),
        };
        let mut dots = vec![NOT_OURS; (WIDTH * HEIGHT) as usize];
        face.draw(&scene, Some(&picture), &mut dots, area);
        for (at, dot) in (0..).zip(&dots) {
            let is_in = area.has((at % WIDTH, at / WIDTH));
            assert_eq!(*dot != NOT_OURS, is_in, "{area:?} {at}");
        }
    }
}

/// On a Mac each dot says that it is seen, whatever drew it, and nothing else is different.
#[test]
fn each_dot_says_that_it_is_seen() {
    let mut on_mac = face();
    // The second one has ground beside it.
    let pictures = [picture(700, 500), picture(100, 60)];
    on_mac.over = OVER;
    let mut dice = Dice(9);
    let mut scene = scene();
    (scene.has_sizes, scene.screens) = (true, Some((1, 3)));
    for turn in 0..200 {
        next(&mut scene, &mut dice);
        scene.card = (turn % 2 == 0).then_some("silent");
        let picture = pictures.get(turn % 3);
        let plain = drawn(&scene, picture);
        let mut dots = vec![0; (WIDTH * HEIGHT) as usize];
        on_mac.draw(&scene, picture, &mut dots, all_of(&scene));
        for (at, dot) in (0..).zip(&dots) {
            assert_eq!(*dot, OVER | plain(at % WIDTH, at / WIDTH), "{turn} {at}");
        }
    }
}

/// Letters of 7 dots with 3 between them.
fn lettered() -> Words {
    let row = |width: u32| {
        let ink = |x: u32| if x % 10 < 7 { 0xf } else { 0 };
        let bytes = (0..width.div_ceil(2)).map(move |two| ink(two * 2) << 4 | ink(two * 2 + 1));
        bytes.collect::<Vec<u8>>()
    };
    let word = |name: &&str| {
        let width = match *name {
            "name" => 200,
            "slow" => 300,
            "more" => 7,
            _ => 40,
        };
        let word = Word {
            width,
            height: 12,
            dots: base64(&row(width).repeat(12)),
        };
        ((*name).to_owned(), word)
    };
    WORDS.iter().map(word).collect()
}

#[test]
fn a_sentence_without_room_ends_after_a_letter() {
    let face = Face::new("coral", 1.0, &lettered()).expect("it is good");
    let (mut seen, ground) = (Vec::new(), 0xea_7f5f);
    for width in 240..900 {
        let scene = Scene {
            width,
            height: 60,
            has_bar: true,
            says: "slow",
            ..Scene::default()
        };
        let mut dots = vec![0; (width * 60) as usize];
        face.draw(&scene, None, &mut dots, all_of(&scene));
        let end = face.button(&scene, Button::FullScreen).x;
        let row = &dots[(24 * width) as usize..][..end as usize];
        let runs: Vec<usize> = row
            .split(|dot| *dot == ground)
            .map(<[u32]>::len)
            .filter(|run| *run > 0)
            .collect();
        // One letter and three dots say nothing: either there are more of them, or none.
        let (mut count, mut gap) = (0, 0);
        for dot in row.iter().chain(&[ground; 20]) {
            gap = if *dot == ground { gap + 1 } else { 0 };
            count += i32::from(gap == 1);
            if gap == 8 {
                assert!(count <= 1 || count > 4, "{width}: {runs:?}");
                count = 0;
            }
        }
        // Each letter is whole, and there is air before the button.
        assert!(runs.iter().all(|run| *run == 7), "{width}: {runs:?}");
        assert!(row[end as usize - 8..].iter().all(|dot| *dot == ground));
        seen.push(runs.len());
    }
    assert_eq!(seen.last(), Some(&(20 + 30)), "all of it, if it has room");
    assert!(seen[0] >= 3, "the name is there in the smallest one");
}

#[test]
fn there_is_a_third_button_only_if_there_is_a_choice() {
    let (face, mut scene) = (face(), scene());
    let place = {
        let area = face.button(&scene, Button::Size);
        (area.x + 23, area.y + 16)
    };
    assert_eq!(face.hit(&scene, place), None);
    scene.has_sizes = true;
    assert_eq!(face.hit(&scene, place), Some(Button::Size));
    // The plus gets a minus.
    let sign = |scene: &Scene| {
        let at = drawn(scene, None);
        let area = face.button(scene, Button::Size);
        let dots = (0..32 * 46).map(|n| at(area.x + n % 46, area.y + n / 46));
        dots.collect::<Vec<_>>()
    };
    let plus = sign(&scene);
    scene.is_one = true;
    let minus = sign(&scene);
    // At the left edge, in the middle, there is nothing of a sign.
    let ink = |dots: &[u32]| dots.iter().filter(|dot| **dot != dots[16 * 46 + 2]).count();
    assert!(ink(&plus) > ink(&minus) + 3 && ink(&minus) > 40);
    // A picture that was made larger is smaller dot for dot.
    scene.grows = true;
    assert!(sign(&scene) == plus);
    scene.is_one = false;
    assert!(sign(&scene) == minus);
}

/// The view goes to a screen with another scale. The app has made the words only once.
#[test]
fn another_scale_changes_all_of_it() {
    let mut face = Face::new("coral", 1.0, &lettered()).expect("it is good");
    let before = face.button(&scene(), Button::Close);
    for scale in [1.25, 1.5, 2.0, 1.0] {
        face.set_scale(scale);
        assert_eq!(face.bar(), (48.0 * scale).round() as i32);
        let now = face.button(&scene(), Button::Close);
        let should = f64::from(before.width) * scale;
        assert!((f64::from(now.width) - should).abs() <= 2.0, "{scale}");
    }
    assert_eq!(face.button(&scene(), Button::Close), before);
    // Back again, it is as sharp as it was.
    let mut dots = vec![0; (WIDTH * HEIGHT) as usize];
    face.draw(&scene(), None, &mut dots, all_of(&scene()));
    let row = &dots[(24 * WIDTH) as usize..][..200];
    assert!(row.iter().all(|dot| [0xea_7f5f, 0x2b_0c04].contains(dot)));
}

#[test]
fn each_screen_has_a_mark_and_the_shown_one_is_full() {
    let mut scene = scene();
    scene.width = 420;
    let (close, size) = (
        face().button(&scene, Button::Close),
        face().button(&scene, Button::Size),
    );
    assert_eq!(Face::buttons(&scene).len(), 2);
    for of in 2..=9 {
        for shown in 1..=of {
            scene.screens = Some((shown, of));
            let area = face().button(&scene, Button::Screens);
            assert_eq!(area.width, 28 + i32::from(of) * 18 - 2);
            assert!(area.x >= 0, "the smallest view has room for it");
            let at = drawn(&scene, None);
            let ground = at(area.x + 10, area.y + 5);
            let is_full = |n: i32| at(area.x + 14 + 18 * n + 8, area.y + 14) != ground;
            let full: Vec<_> = (0..i32::from(of)).filter(|n| is_full(*n)).collect();
            assert_eq!(full, [i32::from(shown) - 1], "{shown} of {of}");
            // The frame of each is there.
            let frames =
                (0..i32::from(of)).filter(|n| at(area.x + 15 + 18 * n, area.y + 14) != ground);
            assert_eq!(frames.count(), usize::from(of));
        }
    }
    // It stays where it is when the picture of another screen has room, or has none.
    let middle = {
        let area = face().button(&scene, Button::Screens);
        (area.x + area.width / 2, area.y + 16)
    };
    for has_sizes in [false, true] {
        scene.has_sizes = has_sizes;
        assert_eq!(face().hit(&scene, middle), Some(Button::Screens));
        let all = Face::buttons(&scene);
        assert_eq!(all.contains(&Button::Size), has_sizes);
        let ends = all.windows(2).map(|two| {
            let [one, next] = [two[0], two[1]].map(|button| face().button(&scene, button));
            next.x - one.x - one.width
        });
        assert!(ends.into_iter().all(|gap| gap == 12), "side by side");
    }
    scene.screens = None;
    assert_eq!(face().button(&scene, Button::Close), close);
    assert_eq!(
        face().button(&scene, Button::Size),
        size,
        "as with one screen"
    );
    assert_eq!(face().hit(&scene, (size.x - 60, 24)), None);
}
