// SPDX-License-Identifier: GPL-3.0-only

//! Text from another device, made harmless before anybody sees it.

/// For a title, a name or a button: one line.
pub fn line(raw: &str, limit: usize) -> String {
    clean(raw, limit, false)
}

/// For a message: line breaks stay, at most two in a row.
pub fn text(raw: &str, limit: usize) -> String {
    clean(raw, limit, true)
}

fn clean(raw: &str, limit: usize, line_breaks: bool) -> String {
    let mut out = String::new();
    let (mut count, mut breaks, mut too_long) = (0, 0, false);
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        let c = match c {
            '\r' if chars.peek() == Some(&'\n') => continue,
            '\n' | '\r' | '\u{2028}' | '\u{2029}' if line_breaks => '\n',
            '\n' | '\r' | '\u{2028}' | '\u{2029}' | '\t' => ' ',
            c if is_harmful(c) => continue,
            c => c,
        };
        breaks = if c == '\n' { breaks + 1 } else { 0 };
        // White space at the start, or after the limit: it changes nothing.
        if breaks > 2 || ((count == 0 || count == limit) && c.is_whitespace()) {
            continue;
        }
        if count == limit {
            too_long = true;
            break;
        }
        out.push(c);
        count += 1;
    }
    if too_long {
        out.pop();
    }
    out.truncate(out.trim_end().len());
    if too_long {
        out.push('…');
    }
    out.shrink_to_fit();
    out
}

/// Characters that control a terminal, turn text around or hide in it. Scripts and emoji need the
/// joiners and marks U+200C to U+200F.
fn is_harmful(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{200B}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{2069}' | '\u{FEFF}' | '\u{E0000}'..='\u{E007F}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_from_the_network_is_harmless() {
        let family = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}";
        let hebrew = "\u{5E9}\u{5DC}\u{5D5}\u{5DD}\u{200F}!";
        for (raw, as_line, as_text) in [
            ("plain", "plain", "plain"),
            ("\u{1b}[2J\u{1b}]0;x\u{7}a", "[2J]0;xa", "[2J]0;xa"),
            ("a\0b\u{7f}c\u{9b}d\u{85}e", "abcde", "abcde"),
            // TwinDesk's task-alerts.js refuses such a title.
            ("A\u{202e}B", "AB", "AB"),
            ("\u{2066}a\u{2069}\u{feff}", "a", "a"),
            ("Pay \u{2063}1\u{2063}2", "Pay 12", "Pay 12"),
            ("a\u{e0001}\u{e007f}b", "ab", "ab"),
            ("a\tb", "a b", "a b"),
            ("a\r\nb\rc\u{2028}d\u{2029}e", "a b c d e", "a\nb\nc\nd\ne"),
            ("a\n\n\u{200b}\n\nb", "a    b", "a\n\nb"),
            (" \r\n\t a \n", "a", "a"),
            ("", "", ""),
            ("\u{200b}\n ", "", ""),
            (family, family, family),
            (hebrew, hebrew, hebrew),
        ] {
            assert_eq!(line(raw, 100), as_line, "{raw:?}");
            assert_eq!(text(raw, 100), as_text, "{raw:?}");
        }
    }

    #[test]
    fn long_text_is_cut_at_a_character() {
        for (raw, cut) in [
            ("\u{20ac}\u{20ac}\u{20ac}", "\u{20ac}\u{20ac}\u{20ac}"),
            (
                "\u{20ac}\u{20ac}\u{20ac} \n\u{202e}",
                "\u{20ac}\u{20ac}\u{20ac}",
            ),
            ("\u{20ac}\u{20ac}\u{20ac}\u{20ac}", "\u{20ac}\u{20ac}…"),
            ("a bcd", "a…"),
            ("abc   d", "ab…"),
        ] {
            assert_eq!(line(raw, 3), cut, "{raw:?}");
        }
        let long = text(&"\u{1F600}".repeat(200_000), 1000);
        assert_eq!(long.chars().count(), 1000);
        assert!(long.capacity() <= 4000);
    }
}
