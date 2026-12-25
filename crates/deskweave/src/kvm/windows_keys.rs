// SPDX-License-Identifier: GPL-3.0-only

//! The places of the keys, as Windows numbers them: "Scan 1 Make" in Microsoft's table
//! (learn.microsoft.com/windows/win32/inputdev/about-keyboard-input). And the mark of our own input.

/// In the extra information of each event that we send. Input without it comes from somebody here, or from
/// another program.
pub const MARK: usize = 0x4457_4b56;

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

/// The evdev code of the key that a hook reports with this number (`VK_...`) at this place. The other way round of
/// [`scan_code`], with all that Windows reports differently from what it takes.
#[cfg(test)] // and on Windows with plan 19h2
pub fn code_of(number: u32, place: u16) -> Option<u16> {
    /// 0xA6 to 0xB7: keys for browsers, sound and programs. Some keyboards report them without a place.
    const BY_NUMBER: [u16; 18] = [
        158, 159, 173, 128, 217, 156, 172, 113, 114, 115, 163, 165, 166, 164, 155, 171, 157, 140,
    ];
    let code = match (number, place) {
        (0x90, _) | (_, 0xE045) => 69,   // Num Lock
        (_, 0x45 | 0xE046) => KEY_PAUSE, // the second one with Ctrl
        (_, 0x54) => 99,                 // Print Screen with Alt
        (_, 0xE036) => 54,               // right Shift
        // Hangul in the place of right Alt, on Korean layouts. So it is no right Alt for our own shortcuts.
        (0x15, 0xE038) => 122,
        (0x87, 0x76) => 194, // F24
        _ => match (1..=217).find(|code| scan_code(*code) == Some(place)) {
            Some(code) => code,
            None => *BY_NUMBER.get(usize::try_from(number.checked_sub(0xA6)?).ok()?)?,
        },
    };
    Some(code)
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
    fn a_key_that_is_typed_here_is_the_same_one_there() {
        for code in (1..=217).filter(|code| scan_code(*code).is_some()) {
            // These two are told apart by their number.
            let number = match code {
                69 => 0x90,
                194 => 0x87,
                _ => 0,
            };
            let place = scan_code(code).expect("it has one");
            assert_eq!(code_of(number, place), Some(code));
        }
        let traps = [
            (0x90, 0xE045, 69), // Num Lock
            (0x13, 0x45, KEY_PAUSE),
            (0x03, 0xE046, KEY_PAUSE), // with Ctrl
            (0x03, 0x46, 70),          // Scroll Lock with Ctrl
            (0x2C, 0x54, 99),          // Print Screen with Alt
            (0xA1, 0xE036, 54),        // right Shift
            (0xA5, 0xE038, 100),       // right Alt
            (0x15, 0xE038, 122),       // Hangul there
            (0x25, 0x4B, 75),          // 4 on the number pad, as an arrow
            (0x25, 0xE04B, 105),
            (0xA6, 0, 158), // without a place
            (0xAD, 0, 113),
            (0xAF, 0, 115),
            (0xB0, 0, 163), // the next track
            (0xB1, 0, 165),
            (0xB3, 0, 164),
            (0xB7, 0, 140),
        ];
        for (number, place, code) in traps {
            assert_eq!(code_of(number, place), Some(code), "{number:#x} {place:#x}");
        }
        for (number, place) in [(0, 0), (0x41, 0), (0xB8, 0), (0xFF, 0x7F), (0xFF, 0xE05E)] {
            assert_eq!(code_of(number, place), None, "{number:#x} {place:#x}");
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
