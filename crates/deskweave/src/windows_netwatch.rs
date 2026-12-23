// SPDX-License-Identifier: GPL-3.0-only

//! Windows tells of each address that comes or goes, on a thread of its own.

use std::ffi::c_void;
use std::io;
use std::ptr::null_mut;
use std::sync::Arc;

use tokio::sync::Notify;
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::NetworkManagement::IpHelper::{
    CancelMibChangeNotify2, MIB_NOTIFICATION_TYPE, MIB_UNICASTIPADDRESS_ROW,
    NotifyUnicastIpAddressChange,
};
use windows_sys::Win32::Networking::WinSock::AF_INET;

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
    changes.news.notified().await;
    Ok(())
}
