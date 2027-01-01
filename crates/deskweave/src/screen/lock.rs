// SPDX-License-Identifier: GPL-3.0-only

//! The lock of this computer, while somebody looks from here. The program for the view does not find it out: it reads what
//! another computer sends, so it has no line to a bus.

/// Done when this computer is locked. Where nobody can tell, never: the view ends there only if it counts as hidden.
/// ponytail: GNOME, KDE and `xss-lock` tell the login service. The lockers of Xfce, MATE and Cinnamon have words of their own.
#[cfg(target_os = "linux")]
pub async fn locked() {
    use deskweave_core::{dbus, portal};
    // ponytail: not where `DBUS_SYSTEM_BUS_ADDRESS` says, as no desktop sets it.
    let path = std::path::PathBuf::from("/run/dbus/system_bus_socket");
    let ended = match dbus::connect(&path.into()).await {
        Ok(mut bus) => portal::until_locked(&mut bus).await,
        Err(e) => Err(e.into()),
    };
    if let Err(e) = ended {
        log::info!("screen: nobody tells when this computer is locked: {e}");
        std::future::pending().await
    }
}

/// ponytail: a lock that is gone again within a second may not be seen. The messages of the system need a window.
#[cfg(not(target_os = "linux"))]
pub async fn locked() {
    while !is_locked() {
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
}

/// Or another person is at the screen.
#[cfg(target_os = "macos")]
fn is_locked() -> bool {
    crate::mac_session::Session::current().is_some_and(|session| {
        session.is("CGSSessionScreenIsLocked") == Some(true)
            || session.is("kCGSSessionOnConsoleKey") == Some(false)
    })
}

/// Or another person is at the screen. A question of Windows for a password is no lock. Unknown is none either: a look that can
/// never begin would be worse.
#[cfg(windows)]
fn is_locked() -> bool {
    use windows_sys::Win32::System::RemoteDesktop::{
        WTS_CURRENT_SESSION, WTS_SESSIONSTATE_LOCK, WTSActive, WTSFreeMemory, WTSINFOEXW,
        WTSQuerySessionInformationW, WTSSessionInfoEx,
    };
    let (mut answer, mut size) = (std::ptr::null_mut(), 0);
    // SAFETY: Windows gives memory of its own, which is read only as far as it goes and then given back once.
    unsafe {
        let here = std::ptr::null_mut();
        let what = WTSSessionInfoEx;
        if WTSQuerySessionInformationW(
            here,
            WTS_CURRENT_SESSION,
            what,
            &raw mut answer,
            &raw mut size,
        ) == 0
        {
            return false;
        }
        let info = answer.cast::<WTSINFOEXW>();
        let is = size as usize >= size_of::<WTSINFOEXW>() && (*info).Level == 1 && {
            let session = (*info).Data.WTSInfoExLevel1;
            session.SessionState != WTSActive
                || session.SessionFlags.cast_unsigned() == WTS_SESSIONSTATE_LOCK
        };
        WTSFreeMemory(info.cast());
        is
    }
}

#[cfg(all(test, not(target_os = "linux")))]
mod tests {
    #[test]
    fn an_open_computer_is_not_locked() {
        assert!(!super::is_locked());
    }
}
