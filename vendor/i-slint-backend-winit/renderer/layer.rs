// SPDX-License-Identifier: GPL-3.0-only

//! Not from Slint, but from Weave. What the app puts on the screen of a Mac: memory that the graphics card reads by itself.
//! It knows the colours of the display, so the processor writes only what is new. A picture in its own memory (`CGImage`,
//! as `softbuffer` makes one each time) would be drawn, copied and converted by the processor each time, all of it.
//!
//! The view of another screen has a layer of its own, in `deskweave-media`: there the painter can draw again whatever a
//! buffer lacks. Slint cannot draw an old area once more, so here it is copied from the buffer that is seen.

use objc2::rc::Retained;
use objc2_core_foundation::{CFDictionary, CFNumber, CFRetained, CFString, CFType};
use objc2_core_graphics::{CGColorSpace, kCGColorSpaceSRGB};
use objc2_io_surface::{
    IOSurfaceLockOptions, IOSurfaceRef, kIOSurfaceBytesPerElement, kIOSurfaceColorSpace,
    kIOSurfaceHeight, kIOSurfacePixelFormat, kIOSurfaceWidth,
};
use objc2_quartz_core::{CALayer, CATransaction, kCAGravityTopLeft};

/// Blue, green, red, and how much of it is seen, one byte each. The last one has to be 255: macOS looks at it, although the
/// layer says that it is opaque.
const BGRA: i32 = i32::from_be_bytes(*b"BGRA");
/// The buffers are a multiple of so many dots wide and high.
const STEP: u32 = 128;
/// 16 MB. Of larger ones there are only two.
const LARGE: usize = 4 << 20;

/// Left, top, right, bottom. The last two are not in it any more.
pub type Area = [usize; 4];

struct Buffer {
    memory: CFRetained<IOSurfaceRef>,
    /// Around all that came since it was written.
    lacks: Area,
}

pub struct Layer {
    /// The one of the view.
    below: Retained<CALayer>,
    layer: Retained<CALayer>,
    size: (u32, u32),
    /// The one of the buffers.
    room: (u32, u32),
    /// Nothing has moved for a while.
    rests: bool,
    /// Nothing is there that could stay.
    is_new: bool,
    seen: Option<CFRetained<IOSurfaceRef>>,
    /// The oldest first.
    others: Vec<Buffer>,
}

impl Layer {
    pub fn new(below: Retained<CALayer>) -> Self {
        let layer = CALayer::new();
        layer.setOpaque(true);
        layer.setGeometryFlipped(true);
        // A buffer can be larger than the app.
        layer.setMasksToBounds(true);
        // SAFETY: a word of the system.
        layer.setContentsGravity(unsafe { kCAGravityTopLeft });
        below.addSublayer(&layer);
        Self {
            below,
            layer,
            size: (0, 0),
            room: (0, 0),
            rests: true,
            is_new: true,
            seen: None,
            others: Vec::new(),
        }
    }

    /// `display` says how large the app can get, `paints` gets all dots, how many of them a row has, and whether it has to write all of them. Otherwise they are what
    /// is seen now. It says what it has written. The answer is `false` if macOS had no memory for it. Then nothing changes
    /// on the screen, and it has to be called once more.
    #[must_use]
    pub fn draw(
        &mut self,
        size: (u32, u32),
        display: impl FnOnce() -> (u32, u32),
        paints: impl FnOnce(&mut [u32], usize, bool) -> Area,
    ) -> bool {
        let fits = size.0 <= self.room.0 && size.1 <= self.room.1;
        if !fits || self.rests && self.size == size && self.is_loose() {
            self.room = room(size);
            // Somebody makes the app larger. The window server gives old buffers back only a second later, so new ones for
            // each step would soon be many. These are for all steps, and when nothing moves any more they get smaller again.
            if !fits && self.size != (0, 0) {
                let (width, height) = display();
                self.room = (self.room.0.max(width), self.room.1.max(height));
            }
            // The layer keeps the old picture until there is a new one.
            self.seen = None;
            self.others.clear();
        }
        if self.size != size {
            (self.size, self.is_new) = (size, true);
        }
        self.rests = false;
        let Some(mut next) = self.free() else {
            // Perhaps there is enough for exactly this size.
            (self.size, self.room) = ((0, 0), (0, 0));
            return false;
        };
        let (row, height) = (next.memory.bytes_per_row() / 4, self.room.1 as usize);
        let mut new = [0; 4];
        let is_written = write(&next.memory, height, |dots| {
            let seen = self.seen.as_ref().filter(|_| !self.is_new);
            let has_the_rest = seen.is_some_and(|seen| {
                seen.bytes_per_row() / 4 == row
                    && read(seen, height, |from| {
                        let [left, top, right, bottom] = next.lacks;
                        for y in top..bottom {
                            let part = y * row + left..y * row + right;
                            dots[part.clone()].copy_from_slice(&from[part]);
                        }
                    })
            });
            new = paints(dots, row, !has_the_rest);
        });
        if !is_written {
            return false;
        }
        self.is_new = false;
        next.lacks = [0; 4];
        if is_empty(new) {
            self.others.push(next);
            return true;
        }
        // Otherwise macOS lets each change of a layer take a quarter of a second.
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        // Not the size of the view: while that changes it can be ahead, and then old dots would be seen beside the picture.
        let scale = self.below.contentsScale();
        let mut frame = self.below.bounds();
        (frame.size.width, frame.size.height) =
            (f64::from(size.0) / scale, f64::from(size.1) / scale);
        self.layer.setFrame(frame);
        self.layer.setContentsScale(scale);
        // SAFETY: a layer takes such memory, and keeps it as long as it needs it.
        unsafe { self.layer.setContents(Some(next.memory.as_ref())) };
        CATransaction::commit();
        for other in &mut self.others {
            other.lacks = around(other.lacks, new);
        }
        if let Some(memory) = self.seen.replace(next.memory) {
            self.others.push(Buffer { memory, lacks: new });
        }
        true
    }

    /// One that macOS does not read. If it reads all, the oldest: then a picture may be seen half old for a moment.
    fn free(&mut self) -> Option<Buffer> {
        if let Some(place) = self.others.iter().position(|it| !it.memory.is_in_use()) {
            return Some(self.others.remove(place));
        }
        let (width, height) = self.room;
        // One is seen, one can be written. A third only while macOS still reads both.
        let most = if width as usize * height as usize > LARGE {
            2
        } else {
            3
        };
        let new = (self.others.len() + 1 < most)
            .then(|| memory((width, height)))
            .flatten();
        match new {
            Some(memory) => Some(Buffer {
                memory,
                lacks: [0, 0, width as usize, height as usize],
            }),
            None if self.others.is_empty() => None,
            None => Some(self.others.remove(0)),
        }
    }

    /// For when nothing has moved for a while: it keeps only the memory that is seen. `true`: that is more than it needs, and
    /// if it draws once more, it takes less.
    pub fn rests(&mut self) -> bool {
        self.rests = true;
        self.others.clear();
        if self.is_loose() {
            return true;
        }
        // macOS had no memory for a new picture. The old one is seen, but only the layer has it.
        let Some(seen) = &self.seen else {
            return false;
        };
        // On Apple silicon the window server keeps the large buffer of a drag until something is drawn again. This makes it
        // look once more.
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        // SAFETY: as in `draw`.
        unsafe {
            self.layer.setContents(None);
            self.layer.setContents(Some(seen.as_ref()));
        }
        CATransaction::commit();
        CATransaction::flush();
        false
    }

    fn is_loose(&self) -> bool {
        self.room != room(self.size)
    }
}

impl Drop for Layer {
    fn drop(&mut self) {
        self.layer.removeFromSuperlayer();
    }
}

/// How large buffers are that fit.
fn room((width, height): (u32, u32)) -> (u32, u32) {
    (width.next_multiple_of(STEP), height.next_multiple_of(STEP))
}

fn is_empty([left, top, right, bottom]: Area) -> bool {
    left >= right || top >= bottom
}

fn around(a: Area, b: Area) -> Area {
    if is_empty(a) {
        return b;
    }
    [
        a[0].min(b[0]),
        a[1].min(b[1]),
        a[2].max(b[2]),
        a[3].max(b[3]),
    ]
}

fn memory((width, height): (u32, u32)) -> Option<CFRetained<IOSurfaceRef>> {
    let (width, height) = (i32::try_from(width).ok()?, i32::try_from(height).ok()?);
    // SAFETY: words of the system.
    let (keys, space) = unsafe {
        let keys = [
            kIOSurfaceWidth,
            kIOSurfaceHeight,
            kIOSurfaceBytesPerElement,
            kIOSurfacePixelFormat,
        ];
        (keys, kCGColorSpaceSRGB)
    };
    let values = [width, height, 4, BGRA].map(CFNumber::new_i32);
    let what = CFDictionary::<CFString, CFNumber>::from_slices(
        &keys,
        &values.each_ref().map(|value| &**value),
    );
    // SAFETY: each value has the type that its word asks for. The length of a row is the matter of the system.
    let memory = unsafe { IOSurfaceRef::new(what.as_opaque()) }?;
    // The colours of the app are meant as on the web, and so they look on other systems.
    let space = CGColorSpace::with_name(Some(space)).and_then(|space| space.property_list());
    if let Some(space) = space {
        let space: &CFType = &space;
        // SAFETY: this word asks for exactly that.
        unsafe { memory.set_value(kIOSurfaceColorSpace, space) };
    }
    Some(memory)
}

/// `does` gets all rows. A row can be longer than the picture is wide. `false`: macOS did not let us write, and `does` did not
/// run.
fn write(memory: &IOSurfaceRef, height: usize, does: impl FnOnce(&mut [u32])) -> bool {
    let how = IOSurfaceLockOptions::empty();
    // SAFETY: nobody asks for the number of the change.
    if unsafe { memory.lock(how, std::ptr::null_mut()) } != 0 {
        return false;
    }
    let length = memory.bytes_per_row() / 4 * height;
    // SAFETY: so many bytes belong to it, a row begins at a multiple of 4, any four bytes are a number, and until `unlock`
    // only we write there. `draw` never has the same memory twice: it took this one out of the list.
    does(unsafe { std::slice::from_raw_parts_mut(memory.base_address().cast().as_ptr(), length) });
    // SAFETY: as above, and with the same options.
    unsafe { memory.unlock(how, std::ptr::null_mut()) };
    true
}

/// The same for the one that is seen. macOS may read it at the same time.
fn read(memory: &IOSurfaceRef, height: usize, does: impl FnOnce(&[u32])) -> bool {
    let how = IOSurfaceLockOptions::ReadOnly;
    // SAFETY: as in `write`.
    if unsafe { memory.lock(how, std::ptr::null_mut()) } != 0 {
        return false;
    }
    let length = memory.bytes_per_row() / 4 * height;
    // SAFETY: as in `write`, and nobody writes to what is seen.
    does(unsafe { std::slice::from_raw_parts(memory.base_address().cast().as_ptr(), length) });
    // SAFETY: as in `write`.
    unsafe { memory.unlock(how, std::ptr::null_mut()) };
    true
}

/// The tests of the app run them (`crates/deskweave-ui/src/lib.rs`): nothing else here tests a library that is not ours.
#[cfg(test)]
mod tests {
    use super::*;
    use objc2_core_foundation::{CGPoint, CGRect, CGSize};

    /// What is seen, without the end of each row.
    fn dots(layer: &Layer) -> Vec<u32> {
        let (width, height) = (layer.size.0 as usize, layer.size.1 as usize);
        let mut all = Vec::new();
        let seen = layer.seen.as_ref().expect("something is seen");
        // SAFETY: only where it is counts.
        let on_the_screen = unsafe { layer.layer.contents() }.expect("it has a picture");
        assert!(std::ptr::addr_eq(&*on_the_screen, &**seen));
        assert!(read(seen, layer.room.1 as usize, |from| {
            for row in from.chunks(seen.bytes_per_row() / 4).take(height) {
                all.extend(&row[..width]);
            }
        }));
        all
    }

    /// Like Slint: it writes only what is new, unless it is told to write all.
    fn paint(layer: &mut Layer, size: (u32, u32), picture: &[u32], new: Area) {
        let points = CGSize::new(f64::from(size.0) / 2., f64::from(size.1) / 2.);
        layer.below.setContentsScale(2.);
        layer
            .below
            .setBounds(CGRect::new(CGPoint::new(0., 0.), points));
        assert!(layer.draw(
            size,
            || (300, 40),
            |dots, row, is_all| {
                let width = size.0 as usize;
                let new = if is_all {
                    [0, 0, width, size.1 as usize]
                } else {
                    new
                };
                for y in new[1]..new[3] {
                    dots[y * row + new[0]..y * row + new[2]]
                        .copy_from_slice(&picture[y * width + new[0]..y * width + new[2]]);
                }
                new
            }
        ));
        assert_eq!(layer.layer.frame(), layer.below.bounds());
        assert_eq!(layer.layer.contentsScale(), 2.);
    }

    #[test]
    fn whichever_buffer_is_seen_it_is_whole() {
        let mut layer = Layer::new(CALayer::new());
        let (mut size, mut picture) = ((70, 9), vec![0; 70 * 9]);
        let mut held = Vec::new();
        for n in 1..60 {
            // In the same buffers, in larger ones, and after a rest in smaller ones.
            if n == 10 {
                (size, picture) = ((33, 20), vec![0; 33 * 20]);
            } else if n == 25 {
                (size, picture) = ((150, 9), vec![0; 150 * 9]);
            }
            assert_eq!(layer.is_loose(), (26..=41).contains(&n), "picture {n}");
            let (left, top) = (n * 7 % (size.0 as usize - 5), n * 3 % (size.1 as usize - 2));
            for y in top..top + 2 {
                picture[y * size.0 as usize + left..][..5].fill(0xff00_0000 + n as u32);
            }
            paint(&mut layer, size, &picture, [left, top, left + 5, top + 2]);
            assert_eq!(dots(&layer), picture, "picture {n}");
            assert!(layer.others.len() < 3);
            // As macOS does: one for a while, then all of them.
            if n % 4 == 0 {
                held.extend(layer.seen.clone());
            }
            if n % 20 > 14 {
                held.extend(layer.others.iter().map(|it| it.memory.clone()));
            }
            held.iter().for_each(|it| it.increment_use_count());
            if n % 20 == 0 {
                assert_eq!(layer.rests(), n == 40);
                assert_eq!(dots(&layer), picture, "at rest after picture {n}");
                assert!(layer.others.is_empty());
                held.clear();
            }
        }
    }

    #[test]
    fn what_macos_reads_is_written_last() {
        let mut layer = Layer::new(CALayer::new());
        let mut next = |reads: [bool; 2]| {
            layer.others.clear();
            for read in reads {
                let memory = memory((128, 128)).expect("there is memory");
                if read {
                    memory.increment_use_count();
                }
                layer.others.push(Buffer {
                    memory,
                    lacks: [0; 4],
                });
            }
            let all = [0, 1].map(|n: usize| layer.others[n].memory.id());
            let it = layer.free().expect("there are two").memory.id();
            all.iter().position(|one| *one == it)
        };
        assert_eq!(next([false, false]), Some(0));
        assert_eq!(next([true, false]), Some(1));
        assert_eq!(next([true, true]), Some(0), "the oldest");
    }

    #[test]
    fn of_large_ones_there_are_two() {
        let size = (3000, 2000);
        let picture = vec![0xff00_00ff; 3000 * 2000];
        let mut layer = Layer::new(CALayer::new());
        for _ in 0..4 {
            paint(&mut layer, size, &picture, [0, 0, 9, 9]);
            layer.seen.iter().for_each(|it| it.increment_use_count());
            assert!(layer.others.len() < 2);
        }
        assert_eq!(dots(&layer), picture);
    }

    #[test]
    fn without_memory_the_old_picture_stays() {
        let mut layer = Layer::new(CALayer::new());
        paint(&mut layer, (8, 8), &[7; 64], [0, 0, 8, 8]);
        assert!(!layer.draw((1 << 30, 1 << 30), || (0, 0), |_, _, _| panic!("no memory")));
        // It can rest before there is memory again.
        assert!(!layer.rests());
        // SAFETY: it is only asked whether there is one.
        assert!(unsafe { layer.layer.contents() }.is_some());
        paint(&mut layer, (8, 8), &[9; 64], [0, 0, 1, 1]);
        assert_eq!(dots(&layer), [9; 64]);
    }
}
