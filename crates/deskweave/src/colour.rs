// SPDX-License-Identifier: GPL-3.0-only

//! One colour for each computer, the same in every app: "Colours" in `docs/plan/06-window.md`.

use serde_json::{Map, Value};

use crate::features::IS_MAC;
use crate::packet::{Packet, TYPE_COLOUR};

pub const COLOURS: [&str; 6] = ["slate", "coral", "leaf", "sand", "sky", "plum"];

/// The colour that a computer has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Colour {
    /// One of [`COLOURS`].
    pub name: &'static str,
    /// The user picked it. If not, it follows from the ID, or the computer gave way.
    pub picked: bool,
}

/// `None` for everything that is not one of [`COLOURS`].
pub fn named(name: &Value) -> Option<&'static str> {
    let name = name.as_str()?;
    COLOURS.into_iter().find(|c| *c == name)
}

/// For [`Colour::gives_way`]: one that was picked here for a device that tells none, as a phone. It cannot move, so
/// it has the empty ID, the smallest, and all that nobody picked give way. A picked one stays.
pub fn here(name: &'static str) -> (&'static str, Colour) {
    let picked = false;
    ("", Colour { name, picked })
}

impl Colour {
    /// Before anybody picks one.
    pub fn first(device_id: &str) -> Self {
        let sum: usize = device_id.bytes().map(usize::from).sum();
        Self {
            name: COLOURS[sum % COLOURS.len()],
            picked: false,
        }
    }

    /// From a packet or a file: `colour` and `picked`.
    pub fn read(from: &Map<String, Value>) -> Option<Self> {
        Some(Self {
            name: named(from.get("colour")?)?,
            picked: from.get("picked") == Some(&Value::Bool(true)),
        })
    }

    pub fn json(self) -> Map<String, Value> {
        // Smaller than `Map::from_iter`, which sorts first.
        let mut map = Map::new();
        map.insert("colour".to_owned(), self.name.into());
        map.insert("picked".to_owned(), self.picked.into());
        map
    }

    /// For a paired device. It also hears whether this is a Mac, and nobody else does: the identity goes to everybody who
    /// connects.
    pub fn packet(self) -> Packet {
        let mut body = self.json();
        body.insert("mac".to_owned(), IS_MAC.into());
        Packet::new(TYPE_COLOUR, body)
    }

    /// What the computer `id` takes instead of this one, if a paired device has the same and the
    /// better right to it. `paired`: what each computer told last, and [`here`] for the others.
    ///
    /// It ends for every number of computers and every order of the packets: only the weaker one
    /// moves, and never to a colour that it knows of another device.
    pub fn gives_way(self, id: &str, paired: &[(&str, Self)]) -> Option<Self> {
        let is_stronger = |(other, theirs): &(&str, Self)| {
            theirs.name == self.name && (!theirs.picked, *other) < (!self.picked, id)
        };
        if !paired.iter().any(is_stronger) {
            return None;
        }
        // The colour of now is that of the stronger one.
        let is_free = |name: &&str| paired.iter().all(|(_, theirs)| theirs.name != *name);
        let name = COLOURS.into_iter().find(is_free)?;
        Some(Self {
            name,
            picked: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::{BTreeMap, VecDeque};

    /// Always the same numbers, so that a failure comes again.
    struct Dice(u64);

    impl Dice {
        fn below(&mut self, n: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 20) as usize % n
        }
    }

    struct Computer {
        id: String,
        colour: Colour,
        /// What each paired one told last. `None`: paired, but nothing came yet.
        told: BTreeMap<usize, Option<Colour>>,
        /// What the user of this one picked for others. From 100 on: phones, which never tell one.
        saved: BTreeMap<usize, &'static str>,
        /// It heard something new, and has not looked yet whether it has to give way.
        looks: bool,
    }

    /// Computers, and the packets on their way: those of one link arrive in their order.
    struct World {
        all: Vec<Computer>,
        links: BTreeMap<(usize, usize), VecDeque<Colour>>,
    }

    impl World {
        fn new(n: usize, are_paired: impl Fn(usize, usize) -> bool, dice: &mut Dice) -> Self {
            let mut all: Vec<Computer> = (0..n)
                .map(|_| {
                    let id = format!("{:08x}", dice.below(1 << 32));
                    Computer {
                        colour: Colour::first(&id),
                        id,
                        told: BTreeMap::new(),
                        // With the phones a colour is left for everybody, up to six computers.
                        saved: (100..100 + dice.below(if n < 7 { 7 - n } else { 3 }))
                            .map(|phone| (phone, COLOURS[dice.below(6)]))
                            .collect(),
                        looks: true,
                    }
                })
                .collect();
            let mut links = BTreeMap::new();
            for (a, b) in (0..n).flat_map(|a| (0..n).map(move |b| (a, b))) {
                if a != b && are_paired(a.min(b), a.max(b)) {
                    all[a].told.insert(b, None);
                    if dice.below(4) == 0 {
                        all[a].saved.insert(b, COLOURS[dice.below(6)]);
                    }
                    links.insert((a, b), VecDeque::new());
                }
            }
            Self { all, links }
        }

        fn tell(&mut self, from: usize, to: usize) {
            let colour = self.all[from].colour;
            let link = self.links.get_mut(&(from, to)).expect("paired");
            link.push_back(colour);
        }

        fn tell_all(&mut self, from: usize) {
            for to in self.all[from].told.keys().copied().collect::<Vec<_>>() {
                self.tell(from, to);
            }
        }

        fn pick(&mut self, who: usize, name: &'static str) {
            self.all[who].colour = Colour { name, picked: true };
            self.all[who].looks = true;
            self.tell_all(who);
        }

        /// The user gives a phone another colour.
        fn paint(&mut self, who: usize, dice: &mut Dice) {
            let phones = self.all[who].saved.range_mut(100..);
            for (_, name) in phones {
                *name = COLOURS[dice.below(6)];
            }
            self.all[who].looks = true;
        }

        /// The link between two ends, what is on its way gets lost, and a new one starts.
        fn link_again(&mut self, a: usize, b: usize) {
            for (from, to) in [(a, b), (b, a)] {
                self.links.get_mut(&(from, to)).expect("paired").clear();
                self.tell(from, to);
            }
        }

        /// One thing that waits happens: a packet arrives, or a computer looks. `false`: nothing waits.
        fn step(&mut self, dice: &mut Dice) -> bool {
            let on_way = self.links.iter().filter(|link| !link.1.is_empty());
            let on_way: Vec<_> = on_way.map(|link| *link.0).collect();
            let look: Vec<_> = (0..self.all.len()).filter(|i| self.all[*i].looks).collect();
            if on_way.is_empty() && look.is_empty() {
                return false;
            }
            let one = dice.below(on_way.len() + look.len());
            if let Some(&(from, to)) = on_way.get(one) {
                let colour = self.links.get_mut(&(from, to)).unwrap().pop_front();
                let known = self.all[to].told.insert(from, colour).expect("paired");
                if known != colour {
                    self.all[to].looks = true;
                    self.tell(to, from);
                }
                return true;
            }
            let who = look[one - on_way.len()];
            self.all[who].looks = false;
            let me = &self.all[who];
            let told = me.told.iter();
            let told = told.filter_map(|(i, c)| Some((self.all[*i].id.as_str(), (*c)?)));
            let tells = |i: &usize| me.told.get(i).is_some_and(Option::is_some);
            let saved = me.saved.iter().filter(|(i, _)| !tells(i));
            let theirs: Vec<_> = told.chain(saved.map(|(_, name)| here(name))).collect();
            if let Some(new) = me.colour.gives_way(&me.id, &theirs) {
                assert!(!new.picked && new.name != me.colour.name);
                self.all[who].colour = new;
                self.tell_all(who);
            }
            true
        }

        /// Until nothing waits. Everybody knows everybody's colour then.
        fn rests(&mut self, dice: &mut Dice) {
            let mut steps = 0;
            while self.step(dice) {
                steps += 1;
                assert!(steps < 5000, "no end");
            }
            for computer in &self.all {
                for (i, told) in &computer.told {
                    assert_eq!(
                        *told,
                        Some(self.all[*i].colour),
                        "an app shows another colour"
                    );
                }
            }
        }

        /// No two paired computers have the same colour, and none that of a phone, but by a pick.
        fn all_differ(&self) -> bool {
            let mut pairs = self.links.keys();
            let is_like_phone = |c: &Computer| {
                let mut phones = c.saved.range(100..);
                !c.colour.picked && phones.any(|(_, name)| *name == c.colour.name)
            };
            pairs.all(|(a, b)| self.all[*a].colour.name != self.all[*b].colour.name)
                && !self.all.iter().any(is_like_phone)
        }
    }

    type Paired = fn(usize, usize) -> bool;
    const EVERYBODY: Paired = |_, _| true;
    const STAR: Paired = |a, _| a == 0;
    const ROW: Paired = |a, b| a + 1 == b;

    #[test]
    fn it_always_comes_to_rest_with_the_same_colours_everywhere() {
        let mut dice = Dice(0x5eed_1e55);
        for round in 0..5000 {
            for (shape, paired) in [EVERYBODY, STAR, ROW].into_iter().enumerate() {
                let n = 2 + round % 5;
                let mut world = World::new(n, paired, &mut dice);
                for (a, b) in world.links.clone().into_keys().filter(|(a, b)| a < b) {
                    world.link_again(a, b);
                }
                // While packets are on their way, users pick, often the same, and links break.
                for _ in 0..dice.below(8) {
                    for _ in 0..dice.below(12) {
                        world.step(&mut dice);
                    }
                    if dice.below(3) == 0 {
                        let links: Vec<_> = world.links.keys().copied().collect();
                        let (a, b) = links[dice.below(links.len())];
                        world.link_again(a, b);
                    } else if dice.below(4) == 0 {
                        world.paint(dice.below(n), &mut dice);
                    } else {
                        world.pick(dice.below(n), COLOURS[dice.below(3)]);
                    }
                }
                world.rests(&mut dice);
                assert!(
                    world.all_differ(),
                    "round {round}, {n} computers, shape {shape}"
                );
            }
        }
    }

    #[test]
    fn more_computers_than_colours_come_to_rest_too() {
        let mut dice = Dice(0x5eed_0007);
        for round in 0..1500 {
            for paired in [EVERYBODY, STAR] {
                let n = 7 + round % 4;
                let mut world = World::new(n, paired, &mut dice);
                for (a, b) in world.links.clone().into_keys().filter(|(a, b)| a < b) {
                    world.link_again(a, b);
                }
                for _ in 0..dice.below(6) {
                    world.step(&mut dice);
                    world.pick(dice.below(n), COLOURS[dice.below(6)]);
                }
                world.rests(&mut dice);
            }
        }
    }

    #[test]
    fn of_two_only_the_weaker_one_gives_way() {
        let [picked, not] = [true, false].map(|picked| Colour {
            name: "slate",
            picked,
        });
        let coral = Some(Colour {
            name: "coral",
            picked: false,
        });
        for (mine, theirs, small, large) in [
            (picked, picked, None, coral),
            (not, not, None, coral),
            (picked, not, None, None),
            (not, picked, coral, coral),
        ] {
            assert_eq!(mine.gives_way("a", &[("b", theirs)]), small);
            assert_eq!(mine.gives_way("b", &[("a", theirs)]), large);
        }
        // Another colour is no reason, but it is not free.
        let theirs = |name| Colour { name, picked: true };
        assert_eq!(not.gives_way("b", &[("a", theirs("coral"))]), None);
        let both = [("a", theirs("slate")), ("c", theirs("coral"))];
        assert_eq!(not.gives_way("b", &both).map(|c| c.name), Some("leaf"));
        // What is saved for a phone counts like one that cannot move, but a pick stays.
        let sand = not.gives_way("b", &[both[0], both[1], here("leaf")]);
        assert_eq!(sand.map(|c| c.name), Some("sand"));
        assert_eq!(
            not.gives_way("a", &[here("coral"), here("slate")])
                .map(|c| c.name),
            Some("leaf")
        );
        assert_eq!(not.gives_way("a", &[here("coral")]), None);
        assert_eq!(picked.gives_way("a", &[here("slate")]), None);
        assert_eq!(not.gives_way("a", &COLOURS.map(here)), None);
        // Nothing is free: it stays.
        let six = COLOURS.map(|name| (name, theirs(name)));
        assert_eq!(not.gives_way("zero", &six), None);
    }

    #[test]
    fn the_first_colour_comes_from_the_id_and_all_are_used() {
        // It must never change: a new version would give every computer another colour.
        assert_eq!(Colour::first("0123456789abcdef").name, "slate");
        assert_eq!(Colour::first("0123456789abcdee").name, "plum");
        let mut dice = Dice(7);
        let mut seen = [0; 6];
        for _ in 0..6000 {
            let id: String = (0..32).map(|_| format!("{:x}", dice.below(16))).collect();
            let name = Colour::first(&id).name;
            seen[COLOURS.iter().position(|c| *c == name).unwrap()] += 1;
        }
        assert!(seen.iter().all(|n| (800..1200).contains(n)), "{seen:?}");
    }

    #[test]
    fn what_is_no_colour_is_ignored() {
        for bad in [
            json!({}),
            json!({ "colour": null }),
            json!({ "colour": 3 }),
            json!({ "colour": ["plum"] }),
            json!({ "colour": "Plum" }),
            json!({ "colour": "pink", "picked": true }),
        ] {
            assert_eq!(Colour::read(bad.as_object().unwrap()), None, "{bad}");
        }
        let odd = json!({ "colour": "plum", "picked": "yes" });
        let odd = Colour::read(odd.as_object().unwrap());
        assert_eq!(odd.map(|c| (c.name, c.picked)), Some(("plum", false)));
        for picked in [true, false] {
            let plum = Colour {
                name: "plum",
                picked,
            };
            assert_eq!(Colour::read(&plum.packet().body), Some(plum));
        }
    }
}
