// SPDX-License-Identifier: GPL-3.0-only

//! Windows tells of each address that comes or goes, and of the end of sleep, on a thread of its own.

use std::ffi::c_void;
use std::io;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Once};

use log::warn;
use tokio::sync::Notify;
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::NetworkManagement::IpHelper::{
    CancelMibChangeNotify2, MIB_NOTIFICATION_TYPE, MIB_UNICASTIPADDRESS_ROW,
    NotifyUnicastIpAddressChange,
};
use windows_sys::Win32::Networking::WinSock::AF_INET;
use windows_sys::Win32::System::Power::{
    DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS, PowerRegisterSuspendResumeNotification,
};
use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::Win32::System::WindowsProgramming::QueryUnbiasedInterruptTime;
use windows_sys::Win32::UI::WindowsAndMessaging::{DEVICE_NOTIFY_CALLBACK, PBT_APMRESUMEAUTOMATIC};

/// The end of sleep. For the whole program and until its end, so that Windows can call at any time.
static WAKING: Notify = Notify::const_new();
static HAS_WOKEN: AtomicBool = AtomicBool::new(false);
/// How many milliseconds the computer had slept when somebody last asked.
static SLEPT: AtomicI64 = AtomicI64::new(0);
/// Both clocks go in steps of about 16 ms.
const SHORT_SLEEP: i64 = 1000;

unsafe extern "system" fn power_changed(_: *const c_void, what: u32, _: *const c_void) -> u32 {
    // After each sleep, also if nobody is at the computer.
    if what == PBT_APMRESUMEAUTOMATIC {
        perhaps_woken(true);
    }
    0
}

/// `false` is only a sign, such as a new time on the clock: then our own clocks decide.
pub fn perhaps_woken(is_sure: bool) {
    HAS_WOKEN.fetch_or(is_sure, Ordering::Relaxed);
    WAKING.notify_one();
}

/// Since the start of Windows. Of its two clocks only one goes on in sleep. Setting the time moves neither.
fn slept() -> i64 {
    let mut awake = 0;
    // SAFETY: It writes one number into `awake`. The other one only answers.
    let all = unsafe {
        QueryUnbiasedInterruptTime(&raw mut awake);
        GetTickCount64()
    };
    all.wrapping_sub(awake / 10_000).cast_signed()
}

/// Without a window, because the icon can be off.
fn hear_of_waking() -> io::Result<()> {
    const CALL: &DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS = &DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
        Callback: Some(power_changed),
        Context: null_mut(),
    };
    let mut handle = null_mut();
    // SAFETY: `power_changed` has the right form and uses nothing that ever goes. `CALL` stays, too.
    let code = unsafe {
        let call = (&raw const *CALL).cast_mut().cast();
        PowerRegisterSuspendResumeNotification(DEVICE_NOTIFY_CALLBACK, call, &raw mut handle)
    };
    match code {
        0 => Ok(()),
        code => Err(io::Error::from_raw_os_error(code as i32)),
    }
}

/// Whether the computer has slept since the last question. The news of Windows does not always come, so the
/// clocks are asked, too, whenever something else happens.
pub fn has_woken() -> bool {
    let now = slept();
    let is_longer = now > SLEPT.swap(now, Ordering::Relaxed) + SHORT_SLEEP;
    HAS_WOKEN.swap(false, Ordering::Relaxed) || is_longer
}

pub struct Changes {
    news: Arc<Notify>,
    handle: HANDLE,
}

unsafe extern "system" fn changed(
    news: *const c_void,
    _: *const MIB_UNICASTIPADDRESS_ROW,
    _: MIB_NOTIFICATION_TYPE,
) {
    // SAFETY: `Changes` keeps the `Notify` until Windows has promised to call no more.
    unsafe { &*news.cast::<Notify>() }.notify_one();
}

pub fn open_changes() -> io::Result<Changes> {
    // This function is called again after an error.
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        SLEPT.store(slept(), Ordering::Relaxed);
        if let Err(e) = hear_of_waking() {
            warn!("the end of sleep goes unnoticed: {e}");
        }
    });
    let mut changes = Changes {
        news: Arc::default(),
        handle: null_mut(),
    };
    let news = Arc::as_ptr(&changes.news).cast();
    // SAFETY: `changed` has the right form, and `drop` ends the calls before `news` goes.
    let code = unsafe {
        NotifyUnicastIpAddressChange(AF_INET, Some(changed), news, false, &raw mut changes.handle)
    };
    match code {
        0 => Ok(changes),
        code => Err(io::Error::from_raw_os_error(code as i32)),
    }
}

impl Drop for Changes {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            // SAFETY: The handle is ours and given back once. It waits for a call that still runs.
            unsafe { CancelMibChangeNotify2(self.handle) };
        }
    }
}

pub async fn wait_and_drain(changes: &Changes) -> io::Result<()> {
    tokio::select! {
        () = changes.news.notified() => {}
        () = WAKING.notified() => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::netif;
    use crate::netwatch::{adapter_key_set, watch};
    use std::time::Duration;
    use windows_sys::Win32::UI::WindowsAndMessaging::PBT_APMSUSPEND;

    /// Nobody can send a computer of CI to sleep, so the test calls what Windows would.
    #[tokio::test]
    async fn after_sleep_the_others_hear_of_us_again() {
        hear_of_waking().expect("Windows agrees");
        SLEPT.store(slept(), Ordering::Relaxed);
        let call = |what| {
            // SAFETY: It only looks at the number.
            unsafe { power_changed(null_mut(), what, null_mut()) };
        };
        let same = adapter_key_set(&netif::adapters());
        let (tell, mut told) = tokio::sync::mpsc::unbounded_channel();
        call(PBT_APMSUSPEND);
        assert!(!has_woken());
        call(PBT_APMRESUMEAUTOMATIC);
        let watch = watch(same, |_, has_woken| {
            let _ = tell.send(has_woken);
            std::future::ready(())
        });
        let heard = tokio::time::timeout(Duration::from_secs(20), async {
            tokio::select! {
                () = watch => false,
                said = told.recv() => said == Some(true),
            }
        });
        assert_eq!(heard.await, Ok(true));
        assert!(!has_woken(), "once");
        // The news did not come, but a clock says that there was a sleep.
        SLEPT.store(slept() - 2 * SHORT_SLEEP, Ordering::Relaxed);
        perhaps_woken(false);
        assert_eq!((has_woken(), has_woken()), (true, false));
    }
}
