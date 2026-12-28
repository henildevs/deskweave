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

/// The time of a picture that has a change can be up to 20 ms before the one of the change (measured). A picture with a later
/// time always had it, in 399 changes: the reserve is for other graphics cards. In units of 100 ns, as Windows gives the time
/// of a picture.
const NEAR: i64 = 500_000;
/// What it says can come later than the picture. That does no harm where Windows sends the next one by itself, 20 ms later. If
/// none comes for so long after it said something, this Windows perhaps makes one only when something changed.
pub const SILENCE: Duration = Duration::from_millis(300);
/// Windows sends pictures by itself if there are so many more of them than of reports within `COUNTS`. Reports that come late
/// do not look like that: they would have to be half a second late, at 60 changes a second.
const STEADY: i64 = 30;
const COUNTS: Duration = Duration::from_secs(2);
/// After more reports in a row than this that name more than a quarter of the display it goes: then it saves nothing, and
/// Windows makes fewer pictures with it (33 instead of 45 a second while everything scrolls).
const LARGE: u32 = 3;
/// It looks again whether that is over: after 2 seconds, then after twice as long each time, up to this.
const LONGEST: Duration = Duration::from_secs(8);
/// It is lost with a lock, a game that takes the whole display, or another size.
const TRY_AGAIN: Duration = Duration::from_secs(2);

/// More bytes than Windows needs for a long list or the largest pointer.
const MOST: u32 = 4 << 20;

pub struct Bell {
    source: Option<IDXGIOutputDuplication>,
    try_again: Instant,
    /// What changed and when, until a picture has it for certain.
    parts: Vec<(i64, RECT)>,
    /// It did not hear what happened before. The first picture that is certainly newer is compared as a whole.
    deaf_until: Option<i64>,
    /// How many reports in a row named much.
    pub large: u32,
    /// Since this look for a picture there was none for something that it said.
    pub ahead: Option<Instant>,
    /// Windows sends pictures by itself, so nothing can stay missing.
    pub is_steady: bool,
    /// How many more pictures than reports came, and since when.
    more: i64,
    since: Instant,
    /// How long it stays away the next time because of that.
    pause: Duration,
    /// How many dots the display has.
    whole: i64,
    /// Where the pointer was drawn last, and its size.
    pointer: RECT,
    size: (i32, i32),
    /// Until then nothing is heard, as if Windows told it later than the picture came.
    #[cfg(test)]
    pub late: Option<Instant>,
    /// The next time it is lost.
    #[cfg(test)]
    pub breaks: bool,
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
        Self::with(open(device, monitor).ok())
    }

    fn with(source: Option<IDXGIOutputDuplication>) -> Self {
        Self {
            source,
            try_again: Instant::now() + TRY_AGAIN,
            parts: Vec::new(),
            deaf_until: Some(now()),
            large: 0,
            ahead: None,
            is_steady: false,
            more: 0,
            since: Instant::now(),
            pause: TRY_AGAIN,
            whole: 0,
            pointer: RECT::default(),
            size: (0, 0),
            #[cfg(test)]
            late: None,
            #[cfg(test)]
            breaks: false,
        }
    }

    pub fn is_there(&self) -> bool {
        self.source.is_some()
    }

    /// What may be different in a picture of this time. `None`: nobody knows.
    pub fn changes(
        &mut self,
        device: &ID3D11Device,
        monitor: HMONITOR,
        picture: i64,
        whole: i64,
    ) -> Option<Vec<RectInt32>> {
        // Only now, with a picture of which all is compared: so nothing is lost that it would have told later.
        if self.large > LARGE {
            *self = Self {
                try_again: Instant::now() + self.pause,
                pause: LONGEST.min(self.pause * 2),
                // Its first report always names all of the display. The next one that names much sends it away again.
                large: LARGE - 1,
                ..Self::with(None)
            };
        }
        if self.source.is_none() && self.try_again < Instant::now() {
            let (large, pause) = (self.large, self.pause);
            *self = Self {
                large,
                pause,
                ..Self::new(device, monitor)
            };
        }
        self.whole = whole;
        self.ahead = None;
        if self.since.elapsed() > COUNTS {
            (self.more, self.since) = (0, Instant::now());
        }
        if !self.listen() {
            return None;
        }
        self.more += 1;
        self.is_steady |= self.more > STEADY;
        self.pick(picture)
    }

    /// Whether it said something, and no picture came for long after we heard it. Our own work does not count.
    pub fn is_ahead(&mut self) -> bool {
        if !self.listen() || self.deaf_until.is_none() && self.parts.is_empty() {
            self.ahead = None;
            return false;
        }
        self.ahead.get_or_insert_with(Instant::now).elapsed() > SILENCE
    }

    fn listen(&mut self) -> bool {
        let is_there = self.source.clone().is_some_and(|it| self.hear(it).is_ok());
        if !is_there && self.source.is_some() {
            *self = Self::with(None);
        }
        is_there
    }

    fn pick(&mut self, picture: i64) -> Option<Vec<RectInt32>> {
        let is_deaf = self.deaf_until.is_some();
        // What scrolls is named again with each picture, and is copied once.
        let mut parts = Vec::new();
        for (_, part) in &self.parts {
            let part = RectInt32 {
                X: part.left,
                Y: part.top,
                Width: part.right - part.left,
                Height: part.bottom - part.top,
            };
            if !parts.contains(&part) {
                parts.push(part);
            }
        }
        // Only a picture that is newer has it for certain. However old a change is, its picture can still be on the way: Windows
        // makes none while nobody fetches.
        let is_certain = |told: i64| picture >= told + NEAR;
        self.deaf_until = self.deaf_until.filter(|told| !is_certain(*told));
        self.parts.retain(|(told, _)| !is_certain(*told));
        (!is_deaf).then_some(parts)
    }

    fn hear(&mut self, source: IDXGIOutputDuplication) -> Answer<()> {
        #[cfg(test)]
        if self.late.is_some_and(|until| Instant::now() < until) {
            return Ok(());
        }
        #[cfg(test)]
        if std::mem::take(&mut self.breaks) {
            return Err(not_ours());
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
        if (news.TotalMetadataBufferSize).max(news.PointerShapeBufferSize) > MOST {
            return Err(not_ours());
        }
        self.more -= i64::from(news.AccumulatedFrames.max(1));
        if news.LastPresentTime != 0 {
            let bytes = news.TotalMetadataBufferSize;
            let mut moved = vec![
                DXGI_OUTDUPL_MOVE_RECT::default();
                bytes as usize / size_of::<DXGI_OUTDUPL_MOVE_RECT>() + 1
            ];
            let mut drawn = vec![RECT::default(); bytes as usize / size_of::<RECT>() + 1];
            let (mut moves, mut draws) = (0, 0);
            if bytes > 0 {
                // SAFETY: both lists have room for so many bytes.
                unsafe {
                    source.GetFrameMoveRects(bytes, moved.as_mut_ptr(), &raw mut moves)?;
                    source.GetFrameDirtyRects(bytes, drawn.as_mut_ptr(), &raw mut draws)?;
                }
            }
            moved.truncate(moves as usize / size_of::<DXGI_OUTDUPL_MOVE_RECT>());
            drawn.truncate(draws as usize / size_of::<RECT>());
            self.changed(time(news.LastPresentTime), &moved, &drawn);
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
            self.pointed(told, new);
        }
        Ok(())
    }

    fn changed(&mut self, told: i64, moved: &[DXGI_OUTDUPL_MOVE_RECT], drawn: &[RECT]) {
        if moved.is_empty() && drawn.is_empty() {
            // Something, but nobody says where.
            self.deaf_until = Some(told);
        }
        let moved = moved.iter().map(|part| part.DestinationRect);
        let parts: Vec<_> = moved.chain(drawn.iter().copied()).collect();
        let area =
            |part: &RECT| i64::from(part.right - part.left) * i64::from(part.bottom - part.top);
        if parts.len() > MANY || parts.iter().map(area).sum::<i64>() > self.whole / 4 {
            self.large += 1;
        } else {
            (self.large, self.pause) = (0, TRY_AGAIN);
        }
        self.add(told, parts);
    }

    fn pointed(&mut self, told: i64, new: RECT) {
        let old = std::mem::replace(&mut self.pointer, new);
        self.add(told, [old, new]);
    }

    fn add(&mut self, told: i64, parts: impl IntoIterator<Item = RECT>) {
        self.parts
            .extend(parts.into_iter().map(|part| (told, part)));
        // Nobody has asked for long: comparing all is cheaper than a long list.
        if self.parts.len() > MANY {
            self.deaf_until = Some(told);
            self.parts.clear();
        }
    }
}

#[cfg(test)]
mod tests;
