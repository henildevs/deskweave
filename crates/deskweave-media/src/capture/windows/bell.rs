// SPDX-License-Identifier: GPL-3.0-only

//! Before Windows 11 24H2 a picture comes about 50 times a second although nothing changed, and Windows does not say what
//! did. The older way to take the picture (Desktop Duplication) says it. Here it is nothing but a bell: "something changed,
//! there". The picture itself comes as always.
//!
//! Without a bell everything is compared: slower, but never wrong. So it is for a turned display, one at another graphics
//! card, or while too many programs use it.

use std::time::{Duration, Instant};

use windows::Graphics::RectInt32;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D11::ID3D11Device;
use windows::Win32::Graphics::Dxgi::Common::DXGI_MODE_ROTATION_IDENTITY;
use windows::Win32::Graphics::Dxgi::{
    DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO, DXGI_OUTDUPL_MOVE_RECT,
    DXGI_OUTDUPL_POINTER_SHAPE_INFO, IDXGIDevice, IDXGIOutput1, IDXGIOutputDuplication,
};
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::core::Interface;

use super::{Answer, MANY, not_ours};

/// The clocks of picture and bell differ by up to 20 ms, in both directions (measured). In units of 100 ns, as Windows gives
/// the time of a picture.
const NEAR: i64 = 500_000;
/// After a picture, it is asked once more: what it says can come later than the picture.
pub const LATER: Duration = Duration::from_millis(50);
/// It is lost with a lock, a game that takes the whole display, or another size.
const TRY_AGAIN: Duration = Duration::from_secs(2);

pub struct Bell {
    source: Option<IDXGIOutputDuplication>,
    tried: Instant,
    /// What changed and when, until a picture has it for certain.
    parts: Vec<(i64, RECT)>,
    /// It did not hear what happened before. The first picture that is certainly newer is compared as a whole.
    deaf_until: Option<i64>,
    /// Where the pointer was drawn last, and its size.
    pointer: RECT,
    size: (i32, i32),
    /// Until then nothing is heard, as if Windows told it later than the picture came.
    #[cfg(test)]
    pub late: Option<Instant>,
}

/// A time of Windows' exact clock in units of 100 ns.
fn time(ticks: i64) -> i64 {
    let mut each = 0;
    // SAFETY: it only writes the number.
    let _ = unsafe { QueryPerformanceFrequency(&raw mut each) };
    (i128::from(ticks) * 10_000_000 / i128::from(each.max(1))) as i64
}

fn now() -> i64 {
    let mut ticks = 0;
    // SAFETY: it only writes the number.
    let _ = unsafe { QueryPerformanceCounter(&raw mut ticks) };
    time(ticks)
}

fn open(device: &ID3D11Device, monitor: HMONITOR) -> Answer<IDXGIOutputDuplication> {
    // SAFETY: the calls take what the ones before them gave. The last display is followed by an error.
    unsafe {
        let card = device.cast::<IDXGIDevice>()?.GetAdapter()?;
        for n in 0.. {
            let output = card.EnumOutputs(n)?;
            let is = output.GetDesc()?;
            if is.Monitor == monitor {
                // On a turned one the places are other ones than in the picture.
                if is.Rotation != DXGI_MODE_ROTATION_IDENTITY {
                    break;
                }
                return output.cast::<IDXGIOutput1>()?.DuplicateOutput(device);
            }
        }
    }
    Err(not_ours())
}

impl Bell {
    pub fn new(device: &ID3D11Device, monitor: HMONITOR) -> Self {
        Self {
            source: open(device, monitor).ok(),
            tried: Instant::now(),
            parts: Vec::new(),
            deaf_until: Some(now()),
            pointer: RECT::default(),
            size: (0, 0),
            #[cfg(test)]
            late: None,
        }
    }

    #[cfg(test)]
    pub fn lose(&mut self) {
        (self.source, self.tried) = (None, Instant::now());
    }

    /// Something changed that no picture has for certain.
    pub fn is_waiting(&self) -> bool {
        !self.parts.is_empty()
    }

    pub fn is_there(&self) -> bool {
        self.source.is_some()
    }

    /// What may be different in a picture of this time. `None`: nobody knows. `is_last`: it was asked for this one already, and
    /// there is no newer one.
    pub fn changes(
        &mut self,
        device: &ID3D11Device,
        monitor: HMONITOR,
        picture: i64,
        is_last: bool,
    ) -> Option<Vec<RectInt32>> {
        if self.source.is_none() && self.tried.elapsed() > TRY_AGAIN {
            *self = Self::new(device, monitor);
        }
        let Some(source) = self.source.clone() else {
            return is_last.then(Vec::new);
        };
        let was_deaf = self.deaf_until;
        if let Err(_lost) = self.hear(source) {
            self.source = None;
            self.tried = Instant::now();
            return None;
        }
        // Since then, all of the last picture is copied already.
        let is_deaf = self.deaf_until.is_some() && !(is_last && self.deaf_until == was_deaf);
        self.deaf_until = self.deaf_until.filter(|until| picture < until + NEAR);
        let area = |part: RECT| RectInt32 {
            X: part.left,
            Y: part.top,
            Width: part.right - part.left,
            Height: part.bottom - part.top,
        };
        // What scrolls is named again with each picture, and is copied once.
        let mut parts = Vec::new();
        for part in self.parts.iter().map(|(_, part)| area(*part)) {
            if !parts.contains(&part) {
                parts.push(part);
            }
        }
        let is_over = now() - 2 * NEAR;
        let deaf_until = &mut self.deaf_until;
        self.parts.retain(|&(told, _)| {
            let is_done = is_last && told < is_over;
            if is_done && picture + NEAR < told {
                // The picture of it never came. The next one is compared as a whole.
                *deaf_until = Some(told);
            }
            !is_done && picture < told + NEAR
        });
        (!is_deaf).then_some(parts)
    }

    fn hear(&mut self, source: IDXGIOutputDuplication) -> Answer<()> {
        #[cfg(test)]
        if self.late.is_some_and(|until| Instant::now() < until) {
            return Ok(());
        }
        loop {
            let (mut news, mut picture) = (DXGI_OUTDUPL_FRAME_INFO::default(), None);
            // SAFETY: it only writes into both, and does not wait.
            match unsafe { source.AcquireNextFrame(0, &raw mut news, &raw mut picture) } {
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(()),
                taken => taken?,
            }
            let noted = self.note(&source, &news);
            // SAFETY: it is the one that was just taken.
            unsafe { source.ReleaseFrame() }?;
            noted?;
        }
    }

    fn note(
        &mut self,
        source: &IDXGIOutputDuplication,
        news: &DXGI_OUTDUPL_FRAME_INFO,
    ) -> Answer<()> {
        let (told, bytes) = (time(news.LastPresentTime), news.TotalMetadataBufferSize);
        if news.LastPresentTime != 0 && bytes == 0 {
            self.deaf_until = Some(told);
        } else if news.LastPresentTime != 0 {
            let mut moved = vec![
                DXGI_OUTDUPL_MOVE_RECT::default();
                bytes as usize / size_of::<DXGI_OUTDUPL_MOVE_RECT>() + 1
            ];
            let mut drawn = vec![RECT::default(); bytes as usize / size_of::<RECT>() + 1];
            let (mut moves, mut draws) = (0, 0);
            // SAFETY: both lists have room for so many bytes.
            unsafe {
                source.GetFrameMoveRects(bytes, moved.as_mut_ptr(), &raw mut moves)?;
                source.GetFrameDirtyRects(bytes, drawn.as_mut_ptr(), &raw mut draws)?;
            }
            moved.truncate(moves as usize / size_of::<DXGI_OUTDUPL_MOVE_RECT>());
            drawn.truncate(draws as usize / size_of::<RECT>());
            let moved = moved.iter().map(|part| part.DestinationRect);
            self.parts
                .extend(moved.chain(drawn).map(|part| (told, part)));
        }
        if news.LastMouseUpdateTime != 0 {
            if news.PointerShapeBufferSize > 0 {
                let mut shape = vec![0u8; news.PointerShapeBufferSize as usize];
                let (mut needed, mut is) = (0, DXGI_OUTDUPL_POINTER_SHAPE_INFO::default());
                // SAFETY: `shape` has the size that is named.
                unsafe {
                    source.GetFramePointerShape(
                        news.PointerShapeBufferSize,
                        shape.as_mut_ptr().cast(),
                        &raw mut needed,
                        &raw mut is,
                    )
                }?;
                self.size = (is.Width as i32, is.Height as i32);
            }
            let told = time(news.LastMouseUpdateTime);
            let (place, (width, height)) = (news.PointerPosition, self.size);
            let (left, top) = (place.Position.x, place.Position.y);
            let new = match place.Visible.as_bool() {
                true => RECT {
                    left,
                    top,
                    right: left + width,
                    bottom: top + height,
                },
                false => RECT::default(),
            };
            let old = std::mem::replace(&mut self.pointer, new);
            self.parts.extend([(told, old), (told, new)]);
        }
        // Nobody has asked for long: comparing all is cheaper than a long list.
        if self.parts.len() > MANY {
            self.deaf_until = self.parts.last().map(|(told, _)| *told);
            self.parts.clear();
        }
        Ok(())
    }
}
