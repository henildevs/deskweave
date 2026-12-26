// SPDX-License-Identifier: GPL-3.0-only

#[cfg(feature = "kvm-portal")]
use super::again::Desktop;
use super::capture::Captured;
use super::late::Reader;
use super::receiver::InjectOp;
#[cfg(feature = "kvm-portal")]
use super::remote_desktop::RemoteDesktop;
use super::virtual_input::VirtualInput;
use crate::features::Reason;

pub enum WaylandBackend {
    Virtual(Box<VirtualInput>),
    #[cfg(feature = "kvm-portal")]
    Portal(Box<RemoteDesktop>),
}

/// By `XDG_CURRENT_DESKTOP`, for example "ubuntu:GNOME".
#[cfg(feature = "kvm-portal")]
pub(super) fn is_gnome(desktop: &str) -> bool {
    desktop.contains("GNOME")
}

/// Does this with the one that is there.
macro_rules! with {
    ($backend:expr, $one:ident => $does:expr) => {
        match $backend {
            Self::Virtual($one) => $does,
            #[cfg(feature = "kvm-portal")]
            Self::Portal($one) => $does,
        }
    };
}

impl WaylandBackend {
    pub async fn open() -> Result<Self, Reason> {
        let e = match VirtualInput::open().await {
            Ok(new) => return Ok(Self::Virtual(Box::new(new))),
            Err(e) => e,
        };

        #[cfg(not(feature = "kvm-portal"))]
        {
            let text = format!("this program was built without portal support; wlroots: {e}");
            Err(Reason::new("not_possible", text))
        }

        #[cfg(feature = "kvm-portal")]
        {
            log::debug!("kvm: wlroots backend unavailable ({e}); trying the portal");
            let opened = async { Desktop::here()?.open(false).await };
            match opened.await {
                Ok(portal) => Ok(Self::Portal(Box::new(portal))),
                Err(Reason { text, why }) => {
                    let text = format!("wlroots: {e}; portal: {text}");
                    let why = why.or(Some("not_possible"));
                    Err(Reason { text, why })
                }
            }
        }
    }

    pub fn backend_name(&self) -> &'static str {
        match self {
            Self::Virtual(_) => "wlroots",
            #[cfg(feature = "kvm-portal")]
            Self::Portal(_) => "libei",
        }
    }

    /// Whether this ended because the portal went.
    #[cfg(feature = "kvm-portal")]
    pub async fn has_portal_ended(&mut self, e: &str) -> bool {
        match self {
            Self::Virtual(_) => false,
            Self::Portal(remote) => remote.has_portal_ended(e).await,
        }
    }

    pub fn apply(&mut self, op: InjectOp) -> Result<(), String> {
        with!(self, one => one.apply(op))
    }

    /// See [`Late::forget`](super::late::Late::forget).
    pub fn forget_waiting(&mut self) {
        with!(self, one => one.late_mut().forget());
    }

    pub fn hindrance(&self) -> Option<Reason> {
        with!(self, one => one.hindrance())
    }

    /// What the desktop says without being asked. Can be dropped at any time.
    pub async fn next(&mut self) -> Captured {
        let next = with!(self, one => one.next().await);
        next.map_or_else(Captured::BackendEnded, Captured::Hindered)
    }

    pub async fn shutdown(self) {
        with!(self, one => one.close().await);
    }
}

#[cfg(all(test, feature = "kvm-portal"))]
mod tests {
    use super::*;

    #[test]
    fn gnome_is_known_also_with_the_name_of_the_system() {
        assert!(is_gnome("GNOME") && is_gnome("ubuntu:GNOME"));
        assert!(!is_gnome("KDE") && !is_gnome(""));
    }
}
