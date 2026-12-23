// SPDX-License-Identifier: GPL-3.0-only
// Derived from TwinDesk (GPL-3.0-only) @ 1004343: linux/filerecv.js, shared/drop.js

//! Names of received files. The other device picks them, so nothing in them is trusted.

const MAX_BYTES: usize = 240;
const MAX_EXTENSION_BYTES: usize = 20;

/// Makes one harmless path component of a name from the network: never empty, `.` or `..`, and
/// hidden only if it `may_hide`. In a received folder it may, or a `.git` would be broken.
pub fn clean_name(raw: &str, may_hide: bool) -> String {
    let base = raw.rsplit('/').next().unwrap_or_default();
    let cleaned: String = base
        .chars()
        .filter(|c| !hides_text(*c))
        .map(|c| match c {
            // A USB stick refuses these.
            '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let mut name = cleaned.trim().to_owned();
    if name.starts_with('.') && !may_hide {
        name.replace_range(..1, "_");
    }
    if name.len() > MAX_BYTES {
        let (stem, extension) = split_extension(&name);
        let room = MAX_BYTES - extension.len();
        name = format!("{}{extension}", &stem[..stem.floor_char_boundary(room)]);
    }
    let name = name.trim_end_matches(|c: char| c == '.' || c.is_whitespace());
    if name.is_empty() { "file" } else { name }.to_owned()
}

/// Characters that hide text, turn it around or break the line: `Report<U+202E>fdp.exe` looks like
/// a PDF, and after U+2028 the ending is on the next line.
pub(super) fn hides_text(c: char) -> bool {
    matches!(c, '\u{61C}' | '\u{200B}'..='\u{200F}' | '\u{2028}'..='\u{202E}'
        | '\u{2060}'..='\u{206F}' | '\u{FEFF}')
}

/// The extension has its dot. It is empty if there is none, or if it is too long to be one.
fn split_extension(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(at) if at > 0 && name.len() - at <= MAX_EXTENSION_BYTES => name.split_at(at),
        _ => (name, ""),
    }
}

/// `photo.jpg`, `photo 2.jpg`, `photo 3.jpg` ... What follows the dot of a folder is no extension:
/// `v1.2`, `v1.2 2`.
pub fn numbered(name: &str, n: u32, is_folder: bool) -> String {
    if n < 2 {
        return name.to_owned();
    }
    let (stem, extension) = if is_folder {
        (name, "")
    } else {
        split_extension(name)
    };
    format!("{stem} {n}{extension}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Component, Path};

    #[test]
    fn names_from_the_network_become_one_harmless_component() {
        let long = format!("{}.jpeg", "\u{e9}".repeat(150));
        let long_clean = format!("{}.jpeg", "\u{e9}".repeat(117));
        let no_extension = "x".repeat(300);
        for (raw, clean) in [
            ("photo.jpg", "photo.jpg"),
            ("../../etc/passwd", "passwd"),
            ("/etc/passwd", "passwd"),
            ("a/b/", "file"),
            ("..", "_"),
            (".", "_"),
            ("", "file"),
            ("  ", "file"),
            (".bashrc", "_bashrc"),
            (" .bashrc", "_bashrc"),
            ("\u{200B}.bashrc", "_bashrc"),
            ("\u{206A}.bashrc", "_bashrc"),
            (
                ".deskweave-0123456789abcdef.part",
                "_deskweave-0123456789abcdef.part",
            ),
            ("a\nb", "a_b"),
            ("\u{1b}[31mred", "_[31mred"),
            ("a\u{9b}b\u{7f}", "a_b_"),
            ("Report\u{202e}fdp.exe", "Reportfdp.exe"),
            ("photo.jpg\u{2028}\u{2029}.exe", "photo.jpg.exe"),
            ("a\\b", "a_b"),
            ("Photo 12:30.jpg", "Photo 12_30.jpg"),
            ("a*?\"<>|", "a______"),
            ("name. .", "name"),
            (" a b ", "a b"),
            (long.as_str(), long_clean.as_str()),
            (no_extension.as_str(), &no_extension[..240]),
        ] {
            let got = clean_name(raw, false);
            assert_eq!(got, clean, "{raw:?}");
            assert!(got.len() <= MAX_BYTES, "{raw:?}");
            let parts: Vec<_> = Path::new(&got).components().collect();
            assert!(matches!(parts[..], [Component::Normal(_)]), "{raw:?}");
        }
    }

    #[test]
    fn in_a_folder_a_name_may_be_hidden_but_never_lead_out() {
        for (raw, clean) in [
            (".git", ".git"),
            ("...a", "...a"),
            (".", "file"),
            ("..", "file"),
            (" .. ", "file"),
            (". .", "file"),
            ("\u{200B}..", "file"),
            ("../..", "file"),
            ("a:b", "a_b"),
            (".env.", ".env"),
        ] {
            assert_eq!(clean_name(raw, true), clean, "{raw:?}");
        }
    }

    #[test]
    fn a_taken_name_gets_a_number_before_its_extension() {
        for (name, n, numbered_name) in [
            ("a.txt", 1, "a.txt"),
            ("a.txt", 2, "a 2.txt"),
            ("a.tar.gz", 3, "a.tar 3.gz"),
            ("README", 2, "README 2"),
            (
                "v1. This is a whole sentence",
                2,
                "v1. This is a whole sentence 2",
            ),
        ] {
            assert_eq!(numbered(name, n, false), numbered_name);
        }
        assert_eq!(numbered("v1.2", 2, true), "v1.2 2");
        assert_eq!(numbered("v1.2", 1, true), "v1.2");
    }
}
