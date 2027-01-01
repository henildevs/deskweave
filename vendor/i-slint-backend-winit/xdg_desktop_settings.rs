// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

use std::cell::Cell;
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::task::{Poll, Waker};
use std::time::Duration;

use i_slint_core::SlintContextWeak;
use i_slint_core::graphics::Color;
use i_slint_core::items::ColorScheme;
use i_slint_core::lengths::LogicalLength;

use crate::SharedBackendData;

/// How long the first windows wait for the appearance query before mapping with
/// defaults. Keep it above portal activation time; a missing portal fails fast.
const APPEARANCE_QUERY_TIMEOUT: Duration = Duration::from_millis(500);

/// Desktop settings that the program tells, and the one-time appearance query
/// the first windows wait for. Updated by [`watch`].
pub(crate) struct DesktopSettings {
    /// Whether the cursor blinks at all.
    cursor_blink_enabled: Cell<bool>,
    /// The cursor blink period, used when blinking is enabled.
    cursor_blink_time: Cell<Duration>,
    pub(crate) click_interval: Cell<Duration>,
    /// True while the appearance query is in flight; the backend holds the first
    /// windows in `inactive_windows` until it clears, to avoid a default flash.
    appearance_pending: Cell<bool>,
}

impl DesktopSettings {
    pub(crate) fn new() -> Self {
        Self {
            cursor_blink_enabled: Cell::new(true),
            cursor_blink_time: Cell::new(crate::DEFAULT_CURSOR_FLASH_CYCLE),
            click_interval: Cell::new(i_slint_core::input::DEFAULT_CLICK_INTERVAL),
            appearance_pending: Cell::new(false),
        }
    }

    /// The cursor blink period, or zero when blinking is disabled.
    pub(crate) fn cursor_flash_cycle(&self) -> Duration {
        if self.cursor_blink_enabled.get() { self.cursor_blink_time.get() } else { Duration::ZERO }
    }

    /// Whether the first windows must still wait for the appearance query.
    pub(crate) fn is_appearance_pending(&self) -> bool {
        self.appearance_pending.get()
    }
}

/// One setting of the desktop. Weave: the program asks the desktop for them, with its own
/// connection to the session bus, and tells them here. Slint did that with the one of `zbus`.
#[derive(Debug, Clone, PartialEq)]
pub enum DesktopSetting {
    /// 1: dark, 2: light, as the portal says it.
    ColorScheme(u32),
    /// Red, green and blue, from 0 to 1.
    AccentColor(f64, f64, f64),
    /// With the size at its end, as GNOME says it: `"Sans Bold 10.5"`.
    FontName(String),
    /// Whether it blinks at all.
    CursorBlink(bool),
    /// In milliseconds.
    CursorBlinkTime(i32),
    /// In milliseconds.
    DoubleClick(i32),
}

/// What was told and not yet applied.
#[derive(Default)]
struct Told {
    /// At most one of each kind, so that a desktop which changes them without a pause fills nothing.
    settings: Vec<DesktopSetting>,
    /// The first windows wait for no more.
    is_known: bool,
    waker: Option<Waker>,
}

/// For the program: from any thread to the windows.
#[derive(Clone)]
pub struct DesktopTeller(Arc<Mutex<Told>>);

impl DesktopTeller {
    fn told(&self) -> MutexGuard<'_, Told> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wake(mut told: MutexGuard<'_, Told>) {
        let waker = told.waker.take();
        drop(told);
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    /// The desktop has this setting now.
    pub fn tell(&self, setting: DesktopSetting) {
        let mut told = self.told();
        let kind = std::mem::discriminant(&setting);
        told.settings.retain(|old| std::mem::discriminant(old) != kind);
        told.settings.push(setting);
        Self::wake(told);
    }

    /// The desktop has said what it has, or nobody can say it: the first windows need not wait.
    pub fn is_known(&self) {
        let mut told = self.told();
        told.is_known = true;
        Self::wake(told);
    }

    /// What was told since the last time.
    async fn next(&self) -> (Vec<DesktopSetting>, bool) {
        std::future::poll_fn(|cx| {
            let mut told = self.told();
            if told.settings.is_empty() && !told.is_known {
                told.waker = Some(cx.waker().clone());
                return Poll::Pending;
            }
            Poll::Ready((std::mem::take(&mut told.settings), std::mem::take(&mut told.is_known)))
        })
        .await
    }
}

static SOURCE: OnceLock<fn(DesktopTeller)> = OnceLock::new();

/// Who tells the settings of the desktop. It is called once, when the event loop is made, and must not
/// wait. Before the first window. Without it nobody asks the desktop.
pub fn set_desktop_settings_source(source: fn(DesktopTeller)) {
    let _ = SOURCE.set(source);
}

/// Handles passed to a setting's `apply` function so it can push the parsed value
/// into the runtime context or the backend.
struct SettingsContext<'a> {
    ctx: &'a SlintContextWeak,
    shared: &'a Weak<SharedBackendData>,
}

fn apply(setting: DesktopSetting, cx: &SettingsContext) {
    match setting {
        DesktopSetting::ColorScheme(value) => apply_color_scheme_value(value, cx),
        DesktopSetting::AccentColor(r, g, b) => {
            if let Some(ctx) = cx.ctx.upgrade() {
                ctx.set_accent_color(Color::from_argb_f32(1.0, r as f32, g as f32, b as f32));
            }
        }
        DesktopSetting::FontName(name) => apply_font_value(&name, cx),
        DesktopSetting::CursorBlink(enabled) => {
            if let Some(shared) = cx.shared.upgrade() {
                shared.desktop_settings.cursor_blink_enabled.set(enabled);
            }
        }
        DesktopSetting::CursorBlinkTime(ms) => {
            if let Some(time) = positive_millis(ms)
                && let Some(shared) = cx.shared.upgrade()
            {
                shared.desktop_settings.cursor_blink_time.set(time);
            }
        }
        DesktopSetting::DoubleClick(ms) => {
            if let Some(interval) = positive_millis(ms)
                && let Some(shared) = cx.shared.upgrade()
            {
                shared.desktop_settings.click_interval.set(interval);
            }
        }
    }
}

/// Parses the trailing point size from a GNOME font description such as
/// `"Helvetica 11"` or `"Sans Bold 10.5"`.
fn parse_font_points(font_name: &str) -> Option<f32> {
    let last = font_name.split_whitespace().next_back()?;
    last.parse::<f32>().ok().filter(|p| p.is_finite() && *p > 0.0)
}

fn xdg_color_scheme_to_slint(value: u32) -> ColorScheme {
    match value {
        1 => ColorScheme::Dark,
        2 => ColorScheme::Light,
        _ => ColorScheme::Unknown,
    }
}

/// Sets the color scheme on the context and pushes the matching winit theme to
/// every mapped window so client-side decorations stay in sync.
fn apply_color_scheme_value(value: u32, cx: &SettingsContext) {
    let scheme = xdg_color_scheme_to_slint(value);
    if let Some(ctx) = cx.ctx.upgrade() {
        ctx.set_color_scheme(scheme);
    }
    let Some(shared) = cx.shared.upgrade() else { return };
    let theme = match scheme {
        ColorScheme::Dark => Some(winit::window::Theme::Dark),
        ColorScheme::Light => Some(winit::window::Theme::Light),
        ColorScheme::Unknown => None,
        _ => None,
    };
    for adapter_weak in shared.active_windows.borrow().values() {
        if let Some(adapter) = adapter_weak.upgrade()
            && let Some(winit_window) = adapter.winit_window()
        {
            winit_window.set_theme(theme);
        }
    }
}

fn apply_font_value(name: &str, cx: &SettingsContext) {
    if let Some(points) = parse_font_points(name)
        && let Some(ctx) = cx.ctx.upgrade()
    {
        ctx.set_platform_default_font_size(Some(LogicalLength::new(points * 96.0 / 72.0)));
    }
}

fn positive_millis(ms: i32) -> Option<Duration> {
    (ms > 0).then(|| Duration::from_millis(ms as u64))
}

/// Clears the pending flag so the backend creates and shows the first windows.
fn finish_appearance_query(shared: &Weak<SharedBackendData>) {
    if let Some(shared) = shared.upgrade() {
        shared.desktop_settings.appearance_pending.set(false);
    }
}

/// Applies what the program tells, for as long as the backend lives.
async fn watch(
    settings: DesktopTeller,
    shared_data_weak: &Weak<SharedBackendData>,
    ctx_weak: SlintContextWeak,
) {
    // Safety net: create the windows anyway if the portal never answers.
    // After the timer fires, the event loop returns to `about_to_wait`,
    // which then creates any pending inactive windows.
    {
        let shared_weak = shared_data_weak.clone();
        i_slint_core::timers::Timer::single_shot(APPEARANCE_QUERY_TIMEOUT, move || {
            finish_appearance_query(&shared_weak);
        });
    }

    let cx = SettingsContext { ctx: &ctx_weak, shared: shared_data_weak };
    loop {
        let (told, is_known) = settings.next().await;
        for setting in told {
            apply(setting, &cx);
        }
        if is_known {
            // The appearance is known now, so the first windows can be created and shown.
            finish_appearance_query(shared_data_weak);
        }
    }
}

/// Starts the source of the program and the timeout that releases the first windows if
/// the desktop is slow. Returns the task so the backend can abort it.
pub(crate) fn spawn(
    shared_data: &Rc<SharedBackendData>,
    ctx: &SlintContextWeak,
) -> Option<i_slint_core::future::JoinHandle<()>> {
    let source = SOURCE.get()?;
    let strong_ctx = ctx.upgrade().expect("spawn is called while the SlintContext is still alive");
    let settings = DesktopTeller(Arc::default());

    let shared_weak = Rc::downgrade(shared_data);
    let ctx_weak = ctx.clone();
    let for_source = settings.clone();
    let task = strong_ctx
        .spawn_local(async move { watch(settings, &shared_weak, ctx_weak).await })
        .ok()?;
    // Hold back the first windows until the query applies the real appearance.
    shared_data.desktop_settings.appearance_pending.set(true);
    source(for_source);
    Some(task)
}
