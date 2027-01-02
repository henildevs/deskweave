// SPDX-License-Identifier: GPL-3.0-only
//! The scale of the display changes while the view is put away, or as large as the display. It changes the scale of the real
//! one, so it runs only with `DESKWEAVE_TEST_SCREEN=windows`.
use super::*;
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CDS_TYPE, ChangeDisplaySettingsW, DEVMODEW, DISP_CHANGE_SUCCESSFUL, DM_PELSHEIGHT, DM_PELSWIDTH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, PostMessageW, SC_MAXIMIZE, SC_MINIMIZE, SC_RESTORE, SPIF_UPDATEINIFILE,
    SYSTEM_PARAMETERS_INFO_ACTION, SystemParametersInfoW, WM_SYSCOMMAND,
};
use windows::core::w;
use winit::platform::pump_events::EventLoopExtPumpEvents;
use winit::platform::windows::EventLoopBuilderExtWindows;

/// `step`: each is a quarter more than 100 percent.
fn scale(step: u32) {
    /// Without a name in the documents of Windows. Its settings use it for the scale.
    const SET_SCALE: SYSTEM_PARAMETERS_INFO_ACTION = SYSTEM_PARAMETERS_INFO_ACTION(0x9f);
    // SAFETY: The scale is only a number.
    unsafe { SystemParametersInfoW(SET_SCALE, step, None, SPIF_UPDATEINIFILE) }.expect("a scale");
}

/// `None`: as it was before.
fn size(of: Option<(u32, u32)>) {
    let mode = of.map(|(width, height)| DEVMODEW {
        dmSize: size_of::<DEVMODEW>() as u16,
        dmFields: DM_PELSWIDTH | DM_PELSHEIGHT,
        dmPelsWidth: width,
        dmPelsHeight: height,
        ..DEVMODEW::default()
    });
    // SAFETY: `mode` says how large it is.
    let set = unsafe { ChangeDisplaySettingsW(mode.as_ref().map(std::ptr::from_ref), CDS_TYPE(0)) };
    assert_eq!(set, DISP_CHANGE_SUCCESSFUL);
}

/// Also if the test fails half way.
struct AsBefore;

impl Drop for AsBefore {
    fn drop(&mut self) {
        scale(0);
        size(None);
    }
}

/// As the buttons and the taskbar do it.
fn does(what: u32) {
    // SAFETY: Names that end with a zero, and a message that has only a number.
    unsafe {
        let view = FindWindowW(None, w!("scaled")).expect("the view");
        PostMessageW(Some(view), WM_SYSCOMMAND, WPARAM(what as usize), LPARAM(0)).expect("asked");
    }
}

#[test]
fn it_keeps_its_size_at_another_scale() {
    if std::env::var("DESKWEAVE_TEST_SCREEN").as_deref() != Ok("windows") {
        println!("skipped (requires DESKWEAVE_TEST_SCREEN=windows)");
        return;
    }
    let mut events = EventLoop::with_user_event();
    let mut events = events.with_any_thread(true).build().expect("events");
    let _as_before = AsBefore;
    size(Some((1920, 1080)));
    scale(0);
    let (mut app, _said) = rounds::app();
    app.title = "scaled".to_owned();
    let mut until = |app: &mut App, what: &str, is_so: &dyn Fn(&Window) -> bool| {
        let mut since = None;
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            events.pump_app_events(Some(Duration::from_millis(20)), app);
            let window = app.window().expect("a view");
            let now = Instant::now();
            since = since.or(Some(now)).filter(|_| is_so(window));
            // Older sizes can still come.
            if since.is_some_and(|since| now - since > Duration::from_millis(500)) {
                return;
            }
            let (size, scale) = (window.inner_size(), window.scale_factor());
            assert!(now < end, "{what}: {size:?}, {scale}");
        }
    };
    let has = |window: &Window, step: u32, size: LogicalSize<f64>| {
        let scale = f64::from(4 + step) / 4.0;
        let (now, size) = (window.inner_size(), size.to_physical::<u32>(scale));
        window.scale_factor() == scale
            && window.is_minimized() == Some(false)
            && now.width.abs_diff(size.width) <= 2
            && now.height.abs_diff(size.height) <= 2
    };

    until(&mut app, "it opens", &|window| has(window, 0, FIRST_SIZE));
    for step in [1, 0] {
        does(SC_MINIMIZE);
        until(&mut app, "put away", &|window| {
            window.is_minimized() == Some(true)
        });
        scale(step);
        does(SC_RESTORE);
        until(&mut app, "it is back", &|window| {
            has(window, step, FIRST_SIZE)
        });
    }
    does(SC_MAXIMIZE);
    for step in [1, 0] {
        scale(step);
        until(&mut app, "as large as the display", &|window| {
            let most = window.current_monitor().expect("a display").size();
            let now = window.inner_size();
            window.is_maximized()
                && window.scale_factor() == f64::from(4 + step) / 4.0
                && now.width == most.width
                && now.height < most.height
        });
    }
    // Not how large it is after that: Windows keeps that size, and can miss a change of the scale while it is busy.

    app.full_screen(true);
    for step in [1, 0] {
        scale(step);
        until(&mut app, "all of the display", &|window| {
            let most = window.current_monitor().expect("a display").size();
            window.scale_factor() == f64::from(4 + step) / 4.0 && window.inner_size() == most
        });
    }
}
