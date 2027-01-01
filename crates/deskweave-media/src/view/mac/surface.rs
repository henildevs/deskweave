// SPDX-License-Identifier: GPL-3.0-only

//! What the view puts on the screen of a Mac: memory that the graphics card reads by itself. It knows the colours of the display
//! and makes a picture larger, so the processor writes only what is new. A picture in its own memory (`CGImage`) would be copied
//! and converted by the processor each time, all of it.

use objc2::rc::Retained;
use objc2_core_foundation::{CFDictionary, CFNumber, CFRetained, CFString, CFType};
use objc2_core_graphics::{CGColorSpace, kCGColorSpaceSRGB};
use objc2_io_surface::{
    IOSurfaceLockOptions, IOSurfaceRef, kIOSurfaceBytesPerElement, kIOSurfaceColorSpace,
    kIOSurfaceHeight, kIOSurfacePixelFormat, kIOSurfaceWidth,
};
use objc2_quartz_core::{CALayer, CATransaction};

use crate::end::End;
use crate::view::face::Area;

/// Blue, green, red, and how much of it is seen, one byte each.
const BGRA: i32 = i32::from_be_bytes(*b"BGRA");
/// One is seen, one can be written. The third only if macOS still reads both.
const MOST: usize = 3;
/// More areas than these are not kept: then all of it is written.
const PIECES: usize = 256;

struct Buffer {
    memory: CFRetained<IOSurfaceRef>,
    /// What came since it was written. `None`: all of it.
    lacks: Option<Vec<Area>>,
}

pub struct Surface {
    pub layer: Retained<CALayer>,
    size: (i32, i32),
    /// The one that is seen is the last one.
    buffers: Vec<Buffer>,
}

impl Surface {
    pub fn new(below: &CALayer) -> Self {
        let layer = CALayer::new();
        below.addSublayer(&layer);
        Self {
            layer,
            size: (0, 0),
            buffers: Vec::new(),
        }
    }

    /// `new` is what looks different since the last time, `None` all of it. `paints` writes all dots of an area.
    pub fn draw(
        &mut self,
        size: (i32, i32),
        new: Option<&[Area]>,
        paints: impl Fn(&mut [u32], Area),
    ) -> Result<(), End> {
        if self.size != size {
            self.size = size;
            self.buffers.clear();
        }
        for buffer in &mut self.buffers {
            buffer.lacks = (buffer.lacks.take().zip(new))
                .filter(|(old, new)| old.len() + new.len() <= PIECES)
                .map(|(mut old, new)| {
                    old.extend(new);
                    old
                });
        }
        let mut next = self.free()?;
        let all = Area {
            x: 0,
            y: 0,
            width: size.0,
            height: size.1,
        };
        write(&next.memory, size.1, |dots| {
            for area in next.lacks.take().unwrap_or_else(|| vec![all]) {
                paints(dots, area);
            }
        })?;
        next.lacks = Some(Vec::new());
        // SAFETY: a layer takes such memory, and keeps it as long as it needs it.
        quietly(|| unsafe { self.layer.setContents(Some(next.memory.as_ref())) });
        self.buffers.push(next);
        Ok(())
    }

    /// One that macOS does not read. If it still has all, the oldest: `write` then waits until it is not read just now. That was
    /// measured on a Mac without a graphics chip; with one, a picture may be seen half old for a moment. To wait here until one
    /// is free cost more of the processor.
    fn free(&mut self) -> Result<Buffer, End> {
        let others = self.buffers.len().saturating_sub(1);
        let free = self.buffers[..others]
            .iter()
            .position(|buffer| !buffer.memory.is_in_use());
        match free {
            Some(place) => Ok(self.buffers.remove(place)),
            None if self.buffers.len() == MOST => Ok(self.buffers.remove(0)),
            None => Ok(Buffer {
                memory: memory(self.size).ok_or(End::DisplayGone)?,
                lacks: None,
            }),
        }
    }

    /// Nothing moves: only what is seen stays. The next time another one is made.
    pub fn rest(&mut self) {
        let others = self.buffers.len().saturating_sub(1);
        self.buffers.drain(..others);
    }

    /// It shows nothing, and keeps no memory.
    pub fn clear(&mut self) {
        if !self.buffers.is_empty() {
            self.buffers.clear();
            // SAFETY: nothing is always good.
            quietly(|| unsafe { self.layer.setContents(None) });
        }
    }
}

fn memory((width, height): (i32, i32)) -> Option<CFRetained<IOSurfaceRef>> {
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
    // As our own capture on a Mac says of its pictures, and as other systems mean them.
    let space = CGColorSpace::with_name(Some(space)).and_then(|space| space.property_list());
    if let Some(space) = space {
        let space: &CFType = &space;
        // SAFETY: this word asks for exactly that.
        unsafe { memory.set_value(kIOSurfaceColorSpace, space) };
    }
    Some(memory)
}

/// `does` gets all rows. A row can be longer than the picture is wide.
fn write(memory: &IOSurfaceRef, height: i32, does: impl FnOnce(&mut [u32])) -> Result<(), End> {
    let how = IOSurfaceLockOptions::empty();
    // SAFETY: nobody asks for the number of the change.
    if unsafe { memory.lock(how, std::ptr::null_mut()) } != 0 {
        return Err(End::DisplayGone);
    }
    let length = memory.bytes_per_row() / 4 * height as usize;
    // SAFETY: so many bytes belong to it, a row begins at a multiple of 4, and between the two calls only we write there.
    does(unsafe { std::slice::from_raw_parts_mut(memory.base_address().cast().as_ptr(), length) });
    // SAFETY: as above.
    unsafe { memory.unlock(how, std::ptr::null_mut()) };
    Ok(())
}

/// Otherwise macOS lets each change of a layer take a quarter of a second.
pub fn quietly(does: impl FnOnce()) {
    CATransaction::begin();
    CATransaction::setDisableActions(true);
    does();
    CATransaction::commit();
}

#[cfg(test)]
use objc2_core_foundation::CGRect;

/// For `rounds.rs`.
#[cfg(test)]
impl Surface {
    /// Where macOS shows it, how large it is, and its dots.
    pub fn stands(&self) -> Option<(CGRect, (i32, i32), Vec<u32>)> {
        // SAFETY: it is only looked at.
        let shown = unsafe { self.layer.contents() };
        let last = self.buffers.last();
        let is = |it: *const u8| shown.as_deref().map(|s| std::ptr::from_ref(s).cast()) == Some(it);
        assert!(last.map_or(shown.is_none(), |b| is(
            std::ptr::from_ref(&*b.memory).cast()
        )));
        let mut all = Vec::new();
        write(&last?.memory, self.size.1, |dots| {
            for row in dots.chunks(dots.len() / self.size.1 as usize) {
                all.extend_from_slice(&row[..self.size.0 as usize]);
            }
        })
        .expect("it can be read");
        assert!(all.iter().all(|dot| dot >> 24 == 0xff), "it is seen");
        Some((self.layer.frame(), self.size, all))
    }

    pub fn has_others(&self) -> bool {
        self.buffers.len() > 1
    }

    /// macOS begins or ends to read some of them.
    pub fn is_read(&self, mut toss: impl FnMut() -> bool) {
        for Buffer { memory, .. } in self.buffers.iter().filter(|_| toss()) {
            if memory.is_in_use() {
                memory.decrement_use_count();
            } else {
                memory.increment_use_count();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// macOS shows the colours as other systems mean them only if the memory says so.
    #[test]
    fn its_colours_are_srgb() {
        let memory = memory((70, 9)).expect("there is room");
        // SAFETY: words of the system.
        let (key, name) = unsafe { (kIOSurfaceColorSpace, kCGColorSpaceSRGB) };
        let space = CGColorSpace::with_name(Some(name)).and_then(|space| space.property_list());
        assert_eq!(memory.value(key), Some(space.expect("macOS knows it")));
    }

    /// Each buffer was written at another time, and all of them have what came since.
    #[test]
    fn whichever_buffer_is_seen_it_is_whole() {
        let mut surface = Surface::new(&CALayer::new());
        let (mut size, mut picture) = ((70, 9), vec![0; 70 * 9]);
        for n in 1_u32..40 {
            // Another size, a few parts, too many of them, and all of it.
            if n == 20 {
                (size, picture) = ((33, 20), vec![0; 33 * 20]);
            }
            let part = |k: i32| Area {
                x: (n as i32 * 7 + k) % (size.0 - 5),
                y: (n as i32 * 3 + k) % (size.1 - 2),
                width: 5,
                height: 2,
            };
            let count = if n % 9 == 0 { PIECES + 1 } else { 2 };
            let new: Vec<_> = (0..count as i32).map(part).collect();
            for area in &new {
                for y in area.y..area.y + area.height {
                    let row = (y * size.0 + area.x) as usize;
                    picture[row..row + area.width as usize].fill(n);
                }
            }
            let new = (n % 7 > 0).then_some(&*new);
            let paints = |dots: &mut [u32], area: Area| {
                let row = dots.len() / size.1 as usize;
                for y in area.y as usize..(area.y + area.height) as usize {
                    let (x, width) = (area.x as usize, area.width as usize);
                    dots[y * row + x..][..width]
                        .copy_from_slice(&picture[y * size.0 as usize + x..][..width]);
                }
            };
            let before = surface.buffers.last().map(|last| last.memory.clone());
            surface.draw(size, new, paints).expect("it can be written");
            let seen = surface.buffers.last().expect("one");
            // macOS would not hear of it, and a person would see how it is written.
            assert_ne!(before.as_ref(), Some(&seen.memory), "the one that was seen");
            write(&seen.memory, size.1, |dots| {
                let rows = dots.chunks(dots.len() / size.1 as usize);
                for (is, should) in rows.zip(picture.chunks(size.0 as usize)) {
                    assert_eq!(&is[..size.0 as usize], should, "{n}");
                }
            })
            .expect("it can be read");
            assert!((1..=MOST).contains(&surface.buffers.len()));
            // As if macOS never stopped reading it.
            if n > 30 {
                seen.memory.increment_use_count();
            }
            if n % 11 == 0 {
                surface.rest();
                assert_eq!(surface.buffers.len(), 1);
            }
        }
        assert_eq!(surface.buffers.len(), MOST);
        surface.clear();
        assert!(surface.buffers.is_empty());
    }
}
