// SPDX-License-Identifier: GPL-3.0-only

//! The picture of the main display, for each system in its own way. For who uses it they all look the same.

#[cfg(target_os = "linux")]
mod memory;
#[cfg(target_os = "linux")]
pub mod x11;

/// The longest side of the pointer's picture. A larger one is made smaller.
#[cfg(target_os = "linux")]
const LARGEST_POINTER: u16 = 384;

/// There is no picture to be had here. The text is for the log.
#[derive(Debug)]
pub struct NotThere(pub String);

/// The capture is over.
#[derive(Debug)]
pub enum End {
    /// The display that is shown was switched off or taken away.
    Gone,
    /// The connection ended. The text is for the log.
    Broken(String),
}

/// What is there to be fetched. It stays so until it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct News {
    pub picture: bool,
    pub pointer: bool,
}

#[derive(Debug)]
pub struct Pointer {
    /// On the display that is shown. `None` while it is on another one.
    pub place: Option<(u16, u16)>,
    /// Only if it is another one than the last time.
    pub shape: Option<Shape>,
}

/// Each pixel is `0xAARRGGBB`, the colours already multiplied by A.
#[derive(Debug, PartialEq, Eq)]
pub struct Shape {
    pub width: u16,
    pub height: u16,
    pub hot_x: u16,
    pub hot_y: u16,
    pub pixels: Vec<u32>,
}

/// The pointer's picture, with every second, third, ... pixel if it is too large.
#[cfg(target_os = "linux")]
fn small((width, height): (u16, u16), hot: (u16, u16), pixels: &[u32]) -> Shape {
    if width == 0 || height == 0 || pixels.len() < usize::from(width) * usize::from(height) {
        return Shape {
            width: 1,
            height: 1,
            hot_x: 0,
            hot_y: 0,
            pixels: vec![0],
        };
    }
    let step = width.max(height).div_ceil(LARGEST_POINTER);
    let rows = pixels.chunks_exact(width.into()).take(height.into());
    let pixels = rows
        .step_by(step.into())
        .flat_map(|row| row.iter().copied().step_by(step.into()))
        .collect();
    let (width, height) = (width.div_ceil(step), height.div_ceil(step));
    Shape {
        width,
        height,
        hot_x: (hot.0 / step).min(width - 1),
        hot_y: (hot.1 / step).min(height - 1),
        pixels,
    }
}
