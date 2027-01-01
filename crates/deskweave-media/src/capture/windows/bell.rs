// SPDX-License-Identifier: GPL-3.0-only

//! Before Windows 11 24H2 a picture comes about 50 times a second although nothing changed, and Windows does not say what
//! did. The older way to take the picture (Desktop Duplication) says it. Here it is nothing but a bell: "something changed,
//! there". The picture itself comes as always.
//!
//! Without a bell everything is compared: slower, but never wrong. So it is while too many programs use it, for a display whose
//! own graphics card does not take the pictures, and on Windows Server 2022 for one that is turned by a quarter.

use std::time::{Duration, Instant};

use windows::Graphics::RectInt32;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D11::ID3D11Device;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_MODE_ROTATION, DXGI_MODE_ROTATION_ROTATE90, DXGI_MODE_ROTATION_ROTATE180,
    DXGI_MODE_ROTATION_ROTATE270,
};
use windows::Win32::Graphics::Dxgi::{
    DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO, DXGI_OUTDUPL_MOVE_RECT,
    DXGI_OUTDUPL_POINTER_SHAPE_INFO, IDXGIAdapter, IDXGIDevice, IDXGIOutput, IDXGIOutput1,
    IDXGIOutputDuplication,
};
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::core::Interface;

use super::{Answer, BUFFERS, MANY, not_ours};

/// The time of a picture that has a change can be up to 20 ms before the one of the change (measured). A picture with a later
/// time always had it, in 399 changes: the reserve is for other graphics cards. In units of 100 ns, as Windows gives the time
/// of a picture.
const NEAR: i64 = 500_000;
/// What it says can come later than the picture. That does no harm where Windows sends the next one by itself, 20 ms later.
/// Else the change would be missing until the next one. So it is trusted only when there were so many more pictures than
/// reports within `COUNTS`. Reports that come late do not look like that: they would have to be half a second late, at 60
/// changes a second. On a faster display it is less. No machine of CI sends pictures by itself: whoever changes this rule tries
/// it on Windows Server 2022 by hand.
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
    /// Windows sends pictures by itself. While it goes on nothing can stay missing.
    pub is_steady: bool,
    /// How many more pictures than reports came, and since when.
    more: i64,
    since: Instant,
    /// How long it stays away the next time because of that.
    pause: Duration,
    /// How large the picture is, and how the display is turned.
    shown: (i32, i32),
    turned: DXGI_MODE_ROTATION,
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

/// The display, if it is connected to this card, and how it is turned.
pub fn output(card: &IDXGIAdapter, monitor: HMONITOR) -> Answer<(IDXGIOutput, DXGI_MODE_ROTATION)> {
    for n in 0.. {
        // SAFETY: both only give something. The last display is followed by an error.
        let (output, is) = unsafe {
            let output = card.EnumOutputs(n)?;
            let is = output.GetDesc()?;
            (output, is)
        };
        if is.Monitor == monitor {
            return Ok((output, is.Rotation));
        }
    }
    Err(not_ours())
}

fn open(
    device: &ID3D11Device,
    monitor: HMONITOR,
) -> Answer<(IDXGIOutputDuplication, DXGI_MODE_ROTATION)> {
    // SAFETY: the calls take what the ones before them gave.
    unsafe {
        let card = device.cast::<IDXGIDevice>()?.GetAdapter()?;
        let (output, turned) = output(&card, monitor)?;
        let source = output.cast::<IDXGIOutput1>()?.DuplicateOutput(device)?;
        Ok((source, turned))
    }
}

/// The reports name places as they are on a display that nobody has turned. Here they are as in the picture of this size.
fn upright(part: RECT, (width, height): (i32, i32), turned: DXGI_MODE_ROTATION) -> RECT {
    let (left, top, right, bottom) = match turned {
        DXGI_MODE_ROTATION_ROTATE90 => {
            (width - part.bottom, part.left, width - part.top, part.right)
        }
        DXGI_MODE_ROTATION_ROTATE180 => (
            width - part.right,
            height - part.bottom,
            width - part.left,
            height - part.top,
        ),
        DXGI_MODE_ROTATION_ROTATE270 => (
            part.top,
            height - part.right,
            part.bottom,
            height - part.left,
        ),
        _ => return part,
    };
    RECT {
        left,
        top,
        right,
        bottom,
    }
}

impl Bell {
    pub fn new(device: &ID3D11Device, monitor: HMONITOR) -> Self {
        Self::with(open(device, monitor).ok())
    }

    fn with(source: Option<(IDXGIOutputDuplication, DXGI_MODE_ROTATION)>) -> Self {
        let (source, turned) = source.unzip();
        Self {
            source,
            turned: turned.unwrap_or_default(),
            try_again: Instant::now() + TRY_AGAIN,
            parts: Vec::new(),
            deaf_until: Some(now()),
            large: 0,
            is_steady: false,
            more: 0,
            since: Instant::now(),
            pause: TRY_AGAIN,
            shown: (0, 0),
            pointer: RECT::default(),
            size: (0, 0),
            #[cfg(test)]
            late: None,
            #[cfg(test)]
            breaks: false,
        }
    }

    #[cfg(test)]
    pub fn is_there(&self) -> bool {
        self.source.is_some()
    }

    /// What may be different in a picture of this time. `None`: nobody knows.
    pub fn changes(
        &mut self,
        device: &ID3D11Device,
        monitor: HMONITOR,
        picture: i64,
        shown: (i32, i32),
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
        self.shown = shown;
        if !self.listen() {
            return None;
        }
        self.picture_came(Instant::now());
        self.pick(picture)
    }

    /// Several moves of a pointer are one report without a frame, and a slow turn of ours finds as many pictures for it as can
    /// wait. Never below zero, so that a busy moment is forgotten soon.
    fn report_came(&mut self, frames: u32) {
        self.more = (self.more - i64::from(frames.max(BUFFERS as u32))).max(0);
    }

    fn picture_came(&mut self, at: Instant) {
        if at.duration_since(self.since) > COUNTS {
            (self.more, self.since) = (0, at);
        }
        self.more += 1;
        self.is_steady |= self.more > STEADY;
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
        self.report_came(news.AccumulatedFrames);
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
                // On a turned display it may lie on its side.
                let side = is.Width.max(is.Height) as i32;
                self.size = (side, side);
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
        let parts = moved.chain(drawn.iter().copied());
        let parts: Vec<_> = parts
            .map(|part| upright(part, self.shown, self.turned))
            .collect();
        let whole = i64::from(self.shown.0) * i64::from(self.shown.1);
        let area =
            |part: &RECT| i64::from(part.right - part.left) * i64::from(part.bottom - part.top);
        if parts.len() > MANY || parts.iter().map(area).sum::<i64>() > whole / 4 {
            self.large += 1;
        } else {
            (self.large, self.pause) = (0, TRY_AGAIN);
        }
        self.add(told, parts);
    }

    fn pointed(&mut self, told: i64, new: RECT) {
        let old = std::mem::replace(&mut self.pointer, new);
        // No machine of the tests draws it by its graphics card on a turned display. So both places count that it can mean.
        let turned = [old, new].map(|part| upright(part, self.shown, self.turned));
        self.add(told, [old, new].into_iter().chain(turned));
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
