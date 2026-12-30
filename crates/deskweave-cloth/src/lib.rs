// SPDX-License-Identifier: GPL-3.0-only
//! The ribbons as cloth, worked out point by point from tables and one piece of 52 x 52 in grey.
//! A crate of its own, because only this one is built for speed.
use std::f32::consts::TAU;

/// The drawing has this size, in steps of its own. `Cloth::new` says how large one step is.
pub const WIDE: f32 = 780.0;
pub const HIGH: f32 = 290.0;
/// The five strips of each colour, from the top, as they look in full light.
pub type Dye = [[f32; 3]; 5];
/// Each strip in all lights, the darkest first.
pub type Shades = [[u8; 3]; 5 * LEVELS];

const PIECE: &[u8; SIDE * SIDE] = include_bytes!("piece.raw");
const SIDE: usize = 52;
const LEVELS: usize = 64;
/// From the darkest light to the brightest one.
const DARKEST: f32 = 0.7;
const LIGHTS: f32 = 0.45;
/// Half of the ribbon across, how high its waves are, and how long.
const HALF: f32 = 46.0;
const HEIGHT: f32 = 52.0;
const TURN: f32 = TAU / 560.0;
const START: f32 = 0.4;
/// How far each strip reaches beyond the end of the ribbon.
const STEPS: [f32; 5] = [16.0, -20.0, 9.0, -34.0, -6.0];
/// How light the cloth is along the wave, from the left and from the right.
const LIGHT: [[f32; 5]; 2] = [
    [0.949, -0.069, -0.106, -0.007, 0.011],
    [0.909, 0.066, -0.006, -0.002, 0.029],
];
const RIB: f32 = 0.024;
/// The thin line between two strips is this much darker.
const SEAM: i16 = 17;
const SHADOW: f32 = 15.0;
/// The ground behind the ribbons, in both looks of the app.
pub const GROUND: [u8; 3] = [28, 33, 38];

/// The ribbon of a computer.
#[derive(Clone, Copy)]
pub struct Rope<'a> {
    pub shades: &'a Shades,
    pub left: bool,
    /// How far it has come from its side, in steps of the drawing.
    pub end: f32,
    /// How far it is moved down.
    pub down: f32,
}

/// One thing to share: a straight strand from each side.
#[derive(Clone, Copy)]
pub struct Tie<'a> {
    pub shades: [&'a Shades; 2],
    /// In pixels, as all of this.
    pub top: f32,
    pub high: f32,
    /// Where each strip of the left one ends, and where each of the right one begins.
    pub ends: [[f32; 5]; 2],
    /// Where its cloth begins. It stays when the ends move, so only what they pass has to be made anew.
    pub from: [[f32; 5]; 2],
    /// How many pixels a step of the piece has.
    pub scale: f32,
}

struct Column {
    middle: f32,
    /// One pixel down, in steps across the ribbon, and the other way round.
    across: f32,
    edge: f32,
    light: i16,
    lean: f32,
}

pub struct Cloth {
    /// The one from the left and the one from the right.
    columns: [Vec<Column>; 2],
    /// Where the left one lies above the other one.
    front: Vec<bool>,
    grain: [i8; SIDE * SIDE],
    /// How light a straight strand is along its way.
    along: [i16; 861],
    scale: f32,
    from: f32,
}

fn level(light: f32) -> i16 {
    ((light - DARKEST) / LIGHTS * LEVELS as f32) as i16
}

#[must_use]
pub fn shades(dye: &Dye) -> Shades {
    let mut all = [[0; 3]; 5 * LEVELS];
    for (i, shade) in all.iter_mut().enumerate() {
        let light = DARKEST + LIGHTS * (i % LEVELS) as f32 / LEVELS as f32;
        *shade = dye[i / LEVELS].map(|c| (c * light).min(255.0) as u8);
    }
    all
}

fn mix(under: [f32; 3], over: [u8; 3], share: f32) -> [f32; 3] {
    let over = over.map(f32::from);
    if share >= 1.0 {
        return over;
    }
    std::array::from_fn(|k| under[k] + (over[k] - under[k]) * share)
}

impl Cloth {
    /// `wide`: the picture in pixels. The drawing stands in its middle, `scale` pixels for each step.
    #[must_use]
    pub fn new(wide: usize, high: usize, scale: f32) -> Self {
        let from = (wide as f32 / scale - WIDE) / 2.0;
        let at = |i: usize| (i as f32 + 0.5) / scale - from;
        let columns = [(1.0, LIGHT[0]), (-1.0, LIGHT[1])].map(|(sign, light)| {
            let column = |i| {
                let turn = TURN * at(i) + START;
                let rise = -sign * HEIGHT * TURN * turn.cos();
                let angle = rise.atan();
                let lean = angle.sin() * 0.55;
                let tall = (angle.cos() + lean * rise) * scale;
                let twice = 2.0 * turn;
                let waves = [1.0, turn.cos(), turn.sin(), twice.cos(), twice.sin()];
                Column {
                    middle: high as f32 / 2.0 - sign * HEIGHT * turn.sin() * scale,
                    across: 1.0 / tall,
                    edge: tall,
                    light: level(waves.iter().zip(light).map(|(w, l)| w * l).sum()),
                    lean,
                }
            };
            (0..wide).map(column).collect()
        });
        let front = |i| (((at(i) * TURN + START) / TAU * 2.0 + 0.5).floor() as i32) % 2 == 0;
        let thread =
            |p| ((f32::from(p) - 128.0) / 45.0 * RIB / LIGHTS * LEVELS as f32).round() as i8;
        Cloth {
            columns,
            front: (0..wide).map(front).collect(),
            grain: PIECE.map(thread),
            along: std::array::from_fn(|x| level(0.95 + 0.07 * (x as f32 / 137.0).cos())),
            scale,
            from,
        }
    }

    /// Which pixels may change when a ribbon comes from `was` to `now`.
    #[must_use]
    pub fn changed(&self, left: bool, was: f32, now: f32) -> [f32; 2] {
        // The steps, and as far as a strip leans.
        let (low, high) = (was.min(now) - 60.0, was.max(now) + 45.0);
        let ends = if left {
            [low, high]
        } else {
            [WIDE - high, WIDE - low]
        };
        ends.map(|x| (x + self.from) * self.scale)
    }

    /// The pixel where the longest strip of a ribbon ends.
    #[must_use]
    pub fn tip(&self, left: bool, end: f32) -> f32 {
        let end = if left {
            end + STEPS[0]
        } else {
            WIDE - end - STEPS[0]
        };
        (end + self.from) * self.scale
    }

    /// Where a ribbon ends of which `seen` pixels are to be seen, up to the tip of its longest strip.
    #[must_use]
    pub fn end(&self, left: bool, seen: f32) -> f32 {
        let columns = &self.columns[usize::from(!left)];
        let at = if left {
            seen
        } else {
            columns.len() as f32 - seen
        };
        let lean = columns[(at as usize).min(columns.len() - 1)].lean;
        let x = at / self.scale - self.from;
        // Each strip leans, so one of its two corners is the first one.
        let corner = |i: usize| {
            let lean = lean * (i.div_ceil(2) as f32 * (2.0 * HALF / 5.0) - HALF);
            let along = if left { x + lean } else { WIDE - x - lean };
            along - STEPS[i / 2]
        };
        (0..10).map(corner).fold(f32::MAX, f32::min)
    }

    /// The columns `from..to`, into a picture that is as wide as that. If there are two or more ribbons, the first
    /// two are woven.
    pub fn paint(&self, out: &mut [u8], from: usize, to: usize, ropes: &[Rope], ties: &[Tie]) {
        for (y, row) in out.chunks_exact_mut((to - from) * 3).enumerate() {
            for (pixel, i) in row.as_chunks_mut::<3>().0.iter_mut().zip(from..to) {
                *pixel = self.point(i, y as f32 + 0.5, ropes);
            }
            let is_here = |t: &&Tie| (t.top..t.top + t.high).contains(&(y as f32 + 0.5));
            if let Some(tie) = ties.iter().find(is_here) {
                self.tie(row, from, y, tie);
            }
        }
    }

    #[inline]
    fn point(&self, i: usize, y: f32, ropes: &[Rope]) -> [u8; 3] {
        let x = (i as f32 + 0.5) / self.scale - self.from;
        let mut colour = GROUND.map(f32::from);
        for turn in 0..ropes.len() {
            // Of the first two the one in front comes last.
            let one = turn ^ usize::from(turn < 2 && ropes.len() > 1 && self.front[i]);
            let rope = &ropes[one];
            let c = &self.columns[usize::from(!rope.left)][i];
            let t = (y - c.middle - rope.down * self.scale) * c.across;
            let d = t + HALF;
            if !(-26.0..2.0 * HALF + 26.0).contains(&d) {
                continue;
            }
            let lean = c.lean * t;
            let along = if rope.left { x + lean } else { WIDE - x - lean };
            if turn == 1 && !(0.0..2.0 * HALF).contains(&d) {
                self.shade(&mut colour, i, y, (d, along - rope.end), &ropes[one ^ 1]);
            }
            let alpha = d.min(2.0 * HALF - d) * c.edge + 0.5;
            if alpha <= 0.0 {
                continue;
            }
            let at = d.clamp(0.0, 2.0 * HALF - 0.01) * (5.0 / (2.0 * HALF));
            let strip = at as usize;
            let left = (rope.end + STEPS[strip] - along) * self.scale + 0.5;
            if left <= 0.0 {
                continue;
            }
            let seam = strip > 0 && (at - strip as f32) * (2.0 * HALF / 5.0) < 0.75;
            let (u, v) = ((x + lean) * 2.0 + 5200.0, d * 2.0 + SIDE as f32);
            let thread = self.grain[v as usize % SIDE * SIDE + u as usize % SIDE];
            let light = c.light + i16::from(thread) - if seam { SEAM } else { 0 };
            let light = light.clamp(0, LEVELS as i16 - 1) as usize;
            let shade = rope.shades[strip * LEVELS + light];
            colour = mix(colour, shade, alpha.min(1.0) * left.min(1.0));
        }
        colour.map(|c| c as u8)
    }

    /// The soft shadow of the ribbon in front, only on the one below it.
    fn shade(
        &self,
        colour: &mut [f32; 3],
        i: usize,
        y: f32,
        (d, beyond): (f32, f32),
        under: &Rope,
    ) {
        let o = &self.columns[usize::from(!under.left)][i];
        let on = (y - o.middle - under.down * self.scale) * o.across + HALF;
        // It falls a little downwards.
        let far = if d < 0.0 {
            5.0 - d
        } else {
            d - 2.0 * HALF - 5.0
        };
        if far < SHADOW && beyond < STEPS[2] && (0.0..2.0 * HALF).contains(&on) {
            let x = (i as f32 + 0.5) / self.scale - self.from + o.lean * (on - HALF);
            let along = if under.left { x } else { WIDE - x };
            if along > under.end + STEPS[(on * (5.0 / (2.0 * HALF))) as usize] {
                return;
            }
            let dark = 1.0 - 0.5 * (1.0 - far.max(0.0) / SHADOW).powi(2);
            *colour = colour.map(|c| c * dark);
        }
    }

    fn tie(&self, row: &mut [u8], from: usize, y: usize, tie: &Tie) {
        let down = y as f32 + 0.5 - tie.top;
        let at = down / tie.high * 5.0;
        let strip = (at as usize).min(4);
        let is_seam = (at - strip as f32) * tie.high / 5.0 < tie.scale.max(1.0);
        let seam = if is_seam { SEAM } else { 0 };
        let v = (down * 2.0 / tie.scale) as usize % SIDE * SIDE;
        let [end, begin] = [tie.ends[0][strip], tie.ends[1][strip]];
        for (pixel, i) in row.as_chunks_mut::<3>().0.iter_mut().zip(from..) {
            let x = i as f32 + 0.5;
            let (side, share) = if x < end + 0.5 {
                (0, end + 0.5 - x)
            } else if x > begin - 0.5 {
                (1, x - begin + 0.5)
            } else {
                continue;
            };
            let u = ((x - tie.from[side][strip]) * 2.0 / tie.scale + 8610.0) as usize;
            // Its light begins at another place on each side.
            let light = self.along[(u + [758, 334][side]) % 861] - seam;
            let light = light + i16::from(self.grain[v + u % SIDE]);
            let light = light.clamp(0, LEVELS as i16 - 1) as usize;
            let shade = tie.shades[side][strip * LEVELS + light];
            *pixel = mix(pixel.map(f32::from), shade, share).map(|c| c as u8);
        }
    }
}

/// A computer as it stands on a desk: its ribbon at the foot of a dark ground, with round corners. RGBA.
/// `dark`: the ground at the top and at the foot.
pub fn tile(out: &mut [u8], wide: usize, corner: f32, shades: &Shades, dark: [[f32; 3]; 2]) {
    let (w, h) = (wide as f32, (out.len() / 4 / wide) as f32);
    let turn = |x: f32| TAU * (x / w * 1.17 - 0.21);
    for (y, row) in out.chunks_exact_mut(wide * 4).enumerate() {
        let y = y as f32 + 0.5;
        for (i, pixel) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let x = i as f32 + 0.5;
            let share = (x / w * 0.35 + y / h) / 1.35;
            let mut colour: [f32; 3] =
                std::array::from_fn(|k| dark[0][k] + (dark[1][k] - dark[0][k]) * share);
            let at = (y / h - 0.63 + 0.095 * turn(x).cos()) / 0.38 * 5.0;
            let edge = at.min(5.0 - at) / 5.0 * 0.38 * h + 0.5;
            if edge > 0.0 {
                let light = level(0.93 - 0.09 * turn(x).cos()).clamp(0, LEVELS as i16 - 1);
                let strip = at.clamp(0.0, 4.99) as usize;
                let shade = shades[strip * LEVELS + light as usize];
                colour = mix(colour, shade, edge.min(1.0));
            } else if at >= 5.0 {
                colour = colour.map(|c| c * (0.55 + 0.45 * ((at - 5.0) / 2.0).min(1.0)));
            }
            // How far it lies from the middle of its corner.
            let past = |v: f32, all: f32| (corner - v).max(v - (all - corner)).max(0.0);
            let alpha = (corner + 0.5 - past(x, w).hypot(past(y, h))).clamp(0.0, 1.0);
            let [r, g, b] = colour.map(|c| c as u8);
            *pixel = [r, g, b, (alpha * 255.0) as u8];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RED: Dye = [[250.0, 100.0, 80.0]; 5];
    const BLUE: Dye = [[80.0, 100.0, 250.0]; 5];

    fn painted(ends: [f32; 2]) -> Vec<u8> {
        let (red, blue) = (shades(&RED), shades(&BLUE));
        let rope = |shades, left, end| Rope {
            shades,
            left,
            end,
            down: 0.0,
        };
        let mut out = vec![0; 780 * 290 * 3];
        let ropes = [rope(&blue, true, ends[0]), rope(&red, false, ends[1])];
        Cloth::new(780, 290, 1.0).paint(&mut out, 0, 780, &ropes, &[]);
        out
    }
    /// How many points are more of the one colour than of the other.
    fn count(out: &[u8], more: usize, less: usize) -> usize {
        let is = |p: &&[u8; 3]| p[more] > p[less].saturating_add(40);
        out.as_chunks::<3>().0.iter().filter(is).count()
    }

    #[test]
    fn a_ribbon_comes_from_its_side_and_no_further() {
        let out = painted([-80.0, 300.0]);
        assert_eq!(count(&out, 2, 0), 0, "nothing of the other one");
        for row in out.as_chunks::<{ 780 * 3 }>().0 {
            assert!(row[..420 * 3].chunks(3).all(|p| p == GROUND));
        }
        assert!(count(&out, 0, 2) > 20_000);
    }

    #[test]
    fn woven_each_lies_above_the_other_one_somewhere() {
        let both = painted([1000.0, 1000.0]);
        let (blue, red) = (painted([1000.0, -80.0]), painted([-80.0, 1000.0]));
        // Where both are, one is hidden. Each one loses something, and neither all.
        for (alone, a, b) in [(&blue, 2, 0), (&red, 0, 2)] {
            let (seen, there) = (count(&both, a, b), count(alone, a, b));
            assert!(seen < there && seen * 10 > there * 6, "{seen} of {there}");
        }
    }

    #[test]
    fn only_the_pieces_that_are_named_change() {
        let (red, blue) = (shades(&RED), shades(&BLUE));
        let cloth = Cloth::new(780, 290, 1.0);
        let draw = |end: f32, from: usize, to: usize| {
            let rope = |shades, left| Rope {
                shades,
                left,
                end,
                down: 0.0,
            };
            let mut out = vec![0; (to - from) * 290 * 3];
            cloth.paint(
                &mut out,
                from,
                to,
                &[rope(&blue, true), rope(&red, false)],
                &[],
            );
            out
        };
        for (was, now) in [(200.0, 210.0), (410.0, 380.0), (700.0, 860.0)] {
            for (from, to) in (0..20).map(|piece| (piece * 39, piece * 39 + 39)) {
                let hit = [true, false].iter().any(|left| {
                    let [low, high] = cloth.changed(*left, was, now);
                    low < to as f32 && high > from as f32
                });
                assert!(
                    hit || draw(was, from, to) == draw(now, from, to),
                    "{was} {from}"
                );
            }
        }
    }

    #[test]
    fn a_strand_ends_where_it_says() {
        let (red, blue) = (shades(&RED), shades(&BLUE));
        let ends = [[100.0; 5], [300.0; 5]];
        let tie = Tie {
            shades: [&blue, &red],
            top: 10.0,
            high: 50.0,
            ends,
            from: ends,
            scale: 1.0,
        };
        let mut out = vec![0; 400 * 80 * 3];
        Cloth::new(400, 80, 0.5).paint(&mut out, 0, 400, &[], &[tie]);
        assert_eq!((count(&out, 2, 0), count(&out, 0, 2)), (100 * 50, 100 * 50));
    }
}
