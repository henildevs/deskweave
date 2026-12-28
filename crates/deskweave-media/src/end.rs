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
    /// The screen that was seen is locked now.
    Locked,
    /// Nobody could see the view for a while.
    Hidden,
    /// The app and this program do not fit, as after an update while the app was open. Only for the own service.
    NoView,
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
        Self::Locked,
        Self::Hidden,
        Self::NoView,
    ];

    pub fn word(self) -> &'static str {
        ENDS[self as usize]
    }

    pub fn number(self) -> u32 {
        self as u32
    }

    /// What whoever looks said. It all means that they do not look any more: a Stop there is not a Stop here, and their
    /// display is not the one that is seen.
    pub fn from_view(number: u64) -> Self {
        match Self::from_number(number) {
            Self::Closed | Self::Stopped | Self::DisplayGone => Self::Closed,
            _ => Self::Broken,
        }
    }

    /// What whoever is seen said.
    pub fn from_show(number: u64) -> Self {
        match Self::from_number(number) {
            Self::Silent | Self::Refused | Self::Version | Self::NoView => Self::Broken,
            end => end,
        }
    }

    /// An unknown number comes from something that is no Weave.
    fn from_number(number: u64) -> Self {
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
            (End::Locked, "locked"),
            (End::Hidden, "hidden"),
            (End::NoView, "no_view"),
        ];
        assert_eq!(words.len(), End::ALL.len());
        for (end, word) in words {
            assert_eq!(end.word(), word);
            assert_eq!(End::from_number(end.number().into()), end);
        }
        assert_eq!(End::from_number(99), End::Broken);
    }

    #[test]
    fn nobody_gives_a_reason_that_is_not_theirs() {
        let from = |of: fn(u64) -> End| End::ALL.map(|end| of(end.number().into()));
        use End::*;
        let view = [
            Closed, Closed, Broken, Broken, Closed, Broken, Broken, Broken, Broken, Broken, Broken,
            Broken,
        ];
        let show = [
            Closed,
            Stopped,
            Broken,
            Broken,
            DisplayGone,
            NothingToShow,
            Permission,
            Broken,
            Broken,
            Locked,
            Hidden,
            Broken,
        ];
        assert_eq!((from(End::from_view), from(End::from_show)), (view, show));
    }
}
