// SPDX-License-Identifier: GPL-3.0-only

use deskweave_core::screen_line::ENDS;

/// Why a session is over. The number goes to the other end, the word to the service.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    /// The person who looks closed the view.
    Closed,
    /// Stop, or the service is gone.
    Stopped,
    /// Nothing came for 10 s, or nobody called.
    Silent,
    /// The other end has another key.
    Refused,
    DisplayGone,
    NothingToShow,
    Permission,
    /// Something came that a Weave does not send, or a part of the system failed.
    Broken,
    Version,
}

impl End {
    const ALL: [Self; ENDS.len()] = [
        Self::Closed,
        Self::Stopped,
        Self::Silent,
        Self::Refused,
        Self::DisplayGone,
        Self::NothingToShow,
        Self::Permission,
        Self::Broken,
        Self::Version,
    ];

    pub fn word(self) -> &'static str {
        ENDS[self as usize]
    }

    pub fn number(self) -> u32 {
        self as u32
    }

    /// What the other end said. An unknown number comes from something that is no Weave.
    pub fn from_number(number: u64) -> Self {
        let known = usize::try_from(number).ok().and_then(|n| Self::ALL.get(n));
        known.copied().unwrap_or(Self::Broken)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_end_has_its_own_word() {
        let words = [
            (End::Closed, "closed"),
            (End::Stopped, "stopped"),
            (End::Silent, "silent"),
            (End::Refused, "refused"),
            (End::DisplayGone, "display_gone"),
            (End::NothingToShow, "nothing_to_show"),
            (End::Permission, "permission"),
            (End::Broken, "broken"),
            (End::Version, "version"),
        ];
        assert_eq!(words.len(), End::ALL.len());
        for (end, word) in words {
            assert_eq!(end.word(), word);
            assert_eq!(End::from_number(end.number().into()), end);
        }
        assert_eq!(End::from_number(99), End::Broken);
    }
}
