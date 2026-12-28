// SPDX-License-Identifier: GPL-3.0-only

//! What macOS says about the screen that this program can use: whether somebody is logged in there, and who.

use core_foundation::base::{CFType, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
#[cfg(feature = "icon")]
use core_foundation::number::CFNumber;
use core_foundation::string::CFString;

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn CGSessionCopyCurrentDictionary() -> CFDictionaryRef;
}

pub struct Session(CFDictionary<CFString, CFType>);

impl Session {
    /// `None`: this program was started without a screen, for example over the network.
    pub fn current() -> Option<Self> {
        // SAFETY: takes nothing, and what it returns is ours.
        let session = unsafe { CGSessionCopyCurrentDictionary() };
        if session.is_null() {
            return None;
        }
        // SAFETY: it is not null, and ours.
        Some(Self(unsafe {
            CFDictionary::wrap_under_create_rule(session)
        }))
    }

    #[cfg_attr(
        not(any(feature = "kvm", feature = "screen")),
        expect(dead_code, reason = "only the mouse and the look ask")
    )]
    pub fn is(&self, key: &'static str) -> Option<bool> {
        let value = self.0.find(CFString::from_static_string(key))?;
        value.downcast::<CFBoolean>().map(bool::from)
    }

    /// macOS says something only while it is locked. In a form that is not known it counts, too.
    #[cfg(feature = "kvm")]
    pub fn is_locked(&self) -> bool {
        let said = self
            .0
            .find(CFString::from_static_string("CGSSessionScreenIsLocked"));
        said.is_some_and(|said| said.downcast::<CFBoolean>().is_none_or(bool::from))
    }

    #[cfg(feature = "icon")]
    pub fn user(&self) -> Option<i64> {
        let key = CFString::from_static_string("kCGSSessionUserIDKey");
        self.0.find(key)?.downcast::<CFNumber>()?.to_i64()
    }
}
