// SPDX-License-Identifier: GPL-3.0-only

//! Displays with HDR. There the white of a page is not the brightest colour. With 8 bits for each colour Windows may cut
//! off everything above the white of old displays: all bright colours would be one. (Server 2025 with a display made by
//! software did not. No real display was tried.) So we take the picture with 16 bits, and make the usual 8 of it, with the
//! white of a page as white. What shines brighter in a film is white, too.

use std::mem::zeroed;

use windows::Win32::Devices::Display::{
    DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL, DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
    DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_SDR_WHITE_LEVEL,
    DISPLAYCONFIG_SOURCE_DEVICE_NAME, DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes,
    QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig,
};

/// The white of a page as the brightest white: every display without HDR.
pub const USUAL: u32 = 1000;

/// How bright the white of a page is on this display, [`USUAL`] if Windows does not say.
pub fn white(name: &[u16; 32]) -> u32 {
    let (mut paths, mut modes) = (0, 0);
    // SAFETY: each call gets room for what it is told, and says how much of that it used. The structures are numbers only.
    unsafe {
        let which = QDC_ONLY_ACTIVE_PATHS;
        if GetDisplayConfigBufferSizes(which, &raw mut paths, &raw mut modes).is_err() {
            return USUAL;
        }
        let mut path = vec![zeroed(); paths as usize];
        let mut mode = vec![zeroed(); modes as usize];
        let (to_paths, to_modes) = (path.as_mut_ptr(), mode.as_mut_ptr());
        if QueryDisplayConfig(
            which,
            &raw mut paths,
            to_paths,
            &raw mut modes,
            to_modes,
            None,
        )
        .is_err()
        {
            return USUAL;
        }
        path.truncate(paths as usize);
        for path in path {
            let mut from = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
                header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                    r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                    size: size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                    adapterId: path.sourceInfo.adapterId,
                    id: path.sourceInfo.id,
                },
                ..Default::default()
            };
            if DisplayConfigGetDeviceInfo((&raw mut from).cast()) != 0
                || from.viewGdiDeviceName != *name
            {
                continue;
            }
            let mut white = DISPLAYCONFIG_SDR_WHITE_LEVEL {
                header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                    r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL,
                    size: size_of::<DISPLAYCONFIG_SDR_WHITE_LEVEL>() as u32,
                    adapterId: path.targetInfo.adapterId,
                    id: path.targetInfo.id,
                },
                ..Default::default()
            };
            if DisplayConfigGetDeviceInfo((&raw mut white).cast()) == 0 && white.SDRWhiteLevel > 0 {
                return white.SDRWhiteLevel;
            }
        }
    }
    USUAL
}

/// The 8 bits for each number with 16 bits.
pub fn table(white: u32) -> Vec<u8> {
    let white = white as f32 / USUAL as f32;
    (0..=u16::MAX)
        .map(|number| {
            let light = (value(number) / white).clamp(0.0, 1.0);
            let colour = if light <= 0.003_130_8 {
                light * 12.92
            } else {
                1.055 * light.powf(1.0 / 2.4) - 0.055
            };
            (colour * 255.0).round() as u8
        })
        .collect()
}

/// 1 bit for the sign, 5 for the size and 10 for the digits.
fn value(number: u16) -> f32 {
    let (size, digits) = (i32::from(number >> 10 & 0x1f), f32::from(number & 0x3ff));
    let value = match size {
        0 => digits / 1024.0 * 2f32.powi(-14),
        // Without end, or no number at all.
        0x1f => f32::MAX,
        _ => (1.0 + digits / 1024.0) * 2f32.powi(size - 15),
    };
    if number >> 15 == 0 { value } else { -value }
}

/// One row: red, green, blue and one that means nothing, 16 bits each, to blue, green, red and nothing with 8.
pub fn convert(table: &[u8], from: &[u8], to: &mut [u8]) {
    let (from, to) = (from.as_chunks::<8>().0, to.as_chunks_mut::<4>().0);
    for (from, to) in from.iter().zip(to) {
        let colour = |at: usize| table[usize::from(u16::from_le_bytes([from[at], from[at + 1]]))];
        *to = [colour(4), colour(2), colour(0), 0];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The nearest number with 16 bits.
    fn number(value: f32) -> u16 {
        let near = |number: &u16| (super::value(*number) - value).abs();
        (0..0x7c00)
            .min_by(|a, b| near(a).total_cmp(&near(b)))
            .expect("one")
    }

    #[test]
    fn each_colour_of_a_page_stays_what_it_was() {
        for white in [USUAL, 1001, 3000, 6000] {
            let table = table(white);
            for colour in 0..=255u8 {
                let part = f32::from(colour) / 255.0;
                let light = if part <= 0.040_45 {
                    part / 12.92
                } else {
                    ((part + 0.055) / 1.055).powf(2.4)
                };
                let number = number(light * white as f32 / 1000.0);
                assert_eq!(table[usize::from(number)], colour, "white {white}");
            }
        }
    }

    #[test]
    fn what_is_brighter_is_white_and_what_is_none_is_black() {
        let table = table(3000);
        assert_eq!(value(0x3c00), 1.0);
        assert_eq!(value(0xc000), -2.0);
        // 4, 65504 and without end; then 0, -2 and no number.
        let is = |numbers: [u16; 3]| numbers.map(|number| table[usize::from(number)]);
        assert_eq!(is([0x4400, 0x7bff, 0x7c00]), [255; 3]);
        assert_eq!(is([0, 0xc000, 0xfc00]), [0; 3]);
        let mut to = [9; 8];
        let row = [0x00, 0x44, 0, 0, 0, 0xc0, 0, 0x3c];
        convert(&table, &row, &mut to);
        assert_eq!(to, [0, 0, 255, 0, 9, 9, 9, 9]);
    }
}
