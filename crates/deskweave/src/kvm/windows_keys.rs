// SPDX-License-Identifier: GPL-3.0-only

//! The places of the keys, as Windows numbers them: "Scan 1 Make" in Microsoft's table
//! (learn.microsoft.com/windows/win32/inputdev/about-keyboard-input).

/// It has no place of its own, see `windows.rs`.
pub const KEY_PAUSE: u16 = 119;

/// Where the key with this evdev code is; `0xE0..`: one of those that PC keyboards got later. `None`: Windows has
/// no such place, or it is Pause. Also not in it: the keys that switch the computer off, to sleep or on. The
/// system of the keyboard's own computer acts on them, and that one is meant.
pub fn scan_code(code: u16) -> Option<u16> {
    Some(match code {
        // Linux took the numbers of the first keyboards over: letters, digits, F1 to F12, the number pad, and
        // the key beside the left Shift (86). Num Lock is 0x45, although that is what Pause sends on the wire.
        1..=83 | 86..=88 => code,
        85 => 0x76,    // Zenkaku/Hankaku
        89 => 0x73,    // the key beside the right Shift in Japan and Brazil
        90 => 0x78,    // Katakana
        91 => 0x77,    // Hiragana
        92 => 0x79,    // Henkan
        93 => 0x70,    // Katakana/Hiragana
        94 => 0x7B,    // Muhenkan
        95 => 0x5C,    // the comma on Japanese number pads
        96 => 0xE01C,  // Enter on the number pad
        97 => 0xE01D,  // right Ctrl
        98 => 0xE035,  // the slash on the number pad
        99 => 0xE037,  // Print Screen
        100 => 0xE038, // right Alt
        102 => 0xE047, // Home
        103 => 0xE048, // up
        104 => 0xE049, // Page Up
        105 => 0xE04B, // left
        106 => 0xE04D, // right
        107 => 0xE04F, // End
        108 => 0xE050, // down
        109 => 0xE051, // Page Down
        110 => 0xE052, // Insert
        111 => 0xE053, // Delete
        113 => 0xE020, // sound off
        114 => 0xE02E, // softer
        115 => 0xE030, // louder
        117 => 0x59,   // the equals sign on the number pad
        121 => 0x7E,   // the comma on Brazilian number pads
        122 => 0x72,   // Hangul
        123 => 0x71,   // Hanja
        124 => 0x7D,   // Yen
        125 => 0xE05B, // left Super, the Windows key
        126 => 0xE05C,
        127 => 0xE05D,                    // menu
        128 => 0xE068,                    // stop, in a browser
        140 => 0xE021,                    // calculator
        155 => 0xE06C,                    // mail
        156 => 0xE066,                    // bookmarks
        157 => 0xE06B,                    // my computer
        158 => 0xE06A,                    // back
        159 => 0xE069,                    // forward
        163 => 0xE019,                    // next track
        164 => 0xE022,                    // play and pause
        165 => 0xE010,                    // previous track
        166 => 0xE024,                    // stop playing
        171 => 0xE06D,                    // media player
        172 => 0xE032,                    // home page
        173 => 0xE067,                    // load again
        183..=193 => 0x64 + (code - 183), // F13 to F23
        194 => 0x76,                      // F24
        217 => 0xE065,                    // search
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_where_microsoft_says() {
        let traps = [
            (69, 0x45),   // Num Lock, not one of the later keys
            (99, 0xE037), // Print Screen
            (93, 0x70),   // Japan
            (89, 0x73),
            (92, 0x79),
            (94, 0x7B),
            (124, 0x7D),
            (122, 0x72), // Korea
            (123, 0x71),
            (86, 0x56),
            (88, 0x58),
            (75, 0x4B), // 4 on the number pad, and the arrow
            (105, 0xE04B),
            (183, 0x64),
            (193, 0x6E),
        ];
        for (code, scan) in traps {
            assert_eq!(scan_code(code), Some(scan), "{code}");
        }
        for code in [0, 84, KEY_PAUSE, 116, 142, 143, 272, 0x200, u16::MAX] {
            assert_eq!(scan_code(code), None, "{code}");
        }
    }

    #[test]
    fn no_two_keys_share_a_place() {
        let mut places: Vec<_> = (0..0x300).filter_map(scan_code).collect();
        places.sort_unstable();
        let shared: Vec<_> = places.windows(2).filter(|two| two[0] == two[1]).collect();
        // Microsoft's table has both, too.
        assert_eq!(shared, [[0x76, 0x76]]);
    }
}
