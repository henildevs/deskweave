// SPDX-License-Identifier: GPL-3.0-only

//! The view: it puts the parts together, draws them, and hears the person who looks. The network has a thread of its own.
//! While the system does not want a new picture, as when nobody can see the view, "Drawn" stays out, and the other end
//! takes no more pictures.

mod answers;
mod face;
mod fit;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "linux")]
mod pointers;

#[cfg(target_os = "linux")]
use std::cell::Cell;
use std::collections::VecDeque;
#[cfg(not(target_os = "macos"))]
use std::num::NonZeroU32;
use std::rc::Rc;
use std::sync::Arc;
#[cfg(target_os = "linux")]
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use deskweave_core::screen_line::FromMedia;
#[cfg(target_os = "macos")]
use mac::Dots;
#[cfg(not(target_os = "macos"))]
use softbuffer::{Context, Rect, Surface};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, MouseButton, MouseScrollDelta, StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, NamedKey};
#[cfg(not(target_os = "macos"))]
use winit::window::Fullscreen;
use winit::window::{CursorIcon, ResizeDirection, Theme, Window, WindowId};

use crate::capture::Shape;
use crate::end::End;
use crate::look::{Newest, News, Say};
use crate::message::{FromView, Note, Screens};
use crate::tiles::{Decoder, Picture};
use crate::{Mouth, View, process};
use answers::Answers;
use face::{Area, Button, Face, Scene};
use fit::{Fit, resized};

/// Before the first picture says how large it is.
const FIRST_SIZE: LogicalSize<f64> = LogicalSize::new(960.0, 600.0);
const SMALLEST: LogicalSize<f64> = LogicalSize::new(420.0, 240.0);
/// A larger screen may still come, and then there is memory for it.
#[cfg(target_os = "linux")]
const ROOM: (u32, u32) = (3840, 2160);
/// So much of the screen it may take by itself.
const OF_SCREEN: f64 = 0.9;
/// Longer than the network needs to end.
const GOODBYE: Duration = Duration::from_secs(2);
/// How long the bar stands there when full screen begins, or when the pointer has left it.
const STAYS: Duration = Duration::from_secs(3);
/// X11 says that it is minimised only a moment after the focus has gone.
const AFTER_FOCUS: Duration = Duration::from_millis(500);
/// Where our bar is the title bar, this many dots at the edge change the size, at 100 %.
const EDGE: f64 = 6.0;
/// Shown again only to be answered.
const DOT: Area = Area {
    x: 0,
    y: 0,
    width: 1,
    height: 1,
};
/// The other pointer is not drawn more often than the screen shows it. If nobody knows how often that is: in a second.
const SHOWN: f64 = 60.0;
/// While only parts are drawn, all of it is shown again this often. On X11 and Windows a part that another program had
/// covered can get lost otherwise.
const ALL: Duration = Duration::from_secs(1);
/// When nothing was drawn for so long, memory that only takes turns is given back: 31 MB for each picture of 3584 x 2240. The
/// next drawing makes all of it anew, so a clock that shows the seconds must not come to it.
#[cfg(target_os = "macos")]
const RESTS: Duration = Duration::from_secs(3);
/// What was new in so many pictures before. Wayland takes turns with two buffers.
const BEFORE: usize = 3;
/// Its shape comes with up to 384 dots a side, and somebody could send it with a picture of a few dots.
const MOST_POINTER: f64 = 4.0;
/// Where the pointer is while it is not on the view: on nothing of it.
const AWAY: (i32, i32) = (-1, i32::MAX);
/// A step of the wheel or of an arrow key, at 100 %.
const STEP: f64 = 60.0;

/// Shows it until the end. Only the thread of the network ends the program.
pub fn view(mut view: View) {
    let mouth = view.mouth;
    if let Err(end) = run(&mut view) {
        mouth.say_end(end);
    }
}

fn run(view: &mut View) -> Result<(), End> {
    let face = Face::new(&view.colour, view.scale, &view.words)?;
    let gone = |_| End::DisplayGone;
    let mut events = EventLoop::with_user_event();
    #[cfg(target_os = "macos")]
    winit::platform::macos::EventLoopBuilderExtMacOS::with_default_menu(&mut events, false);
    let events = events.build().map_err(gone)?;
    #[cfg(target_os = "macos")]
    {
        process::leave_the_dock()?;
        mac::has_a_menu();
    }
    let proxy = events.create_proxy();
    #[cfg(target_os = "macos")]
    debug_assert!(
        crate::fence::has_left_the_dock(),
        "first the Dock, then the network"
    );
    view.begin(move |new| drop(proxy.send_event(new)));
    // A line end in a title does strange things on some desktops.
    let name: String = view.name.chars().filter(|c| !c.is_control()).collect();
    let mut app = App::new(face, view.says.clone(), view.mouth);
    app.title = format!("{name} - {}", deskweave_core::name!());
    app.scene.is_dark = view.dark;
    // Whatever its layer says, macOS looks at that byte of each dot.
    #[cfg(target_os = "macos")]
    {
        app.face.over = face::OVER;
    }
    #[cfg(target_os = "linux")]
    hear_of_a_sudden_end(&view.says, view.mouth);
    let _ = events.run_app(&mut app);
    // It never ends by itself.
    leave(
        &view.says,
        view.mouth,
        app.failed.unwrap_or(End::DisplayGone),
    )
}

/// The other end should hear of it, and with that the program ends. Whatever keeps the thread of the network from it, a
/// moment later it ends all the same.
fn leave(says: &tokio::sync::mpsc::Sender<Say>, mouth: &Mouth, end: End) -> ! {
    #[cfg(target_os = "linux")]
    IS_SHOWN.set(false);
    say_goodbye(says, mouth, end);
    std::process::exit(0)
}

fn say_goodbye(says: &tokio::sync::mpsc::Sender<Say>, mouth: &Mouth, end: End) {
    let _ = says.try_send(Say::End(end));
    std::thread::sleep(GOODBYE);
    mouth.say_end(end);
}

#[cfg(target_os = "linux")]
thread_local! {
    /// If the program ends on this thread now, that is not our doing.
    static IS_SHOWN: Cell<bool> = const { Cell::new(false) };
}

/// When the X server goes away, as after a logout, its library ends the program at once.
#[cfg(target_os = "linux")]
fn hear_of_a_sudden_end(says: &tokio::sync::mpsc::Sender<Say>, mouth: &'static Mouth) {
    static TO: OnceLock<(tokio::sync::mpsc::Sender<Say>, &Mouth)> = OnceLock::new();
    extern "C" fn ends() {
        if let Some((says, mouth)) = TO.get().filter(|_| IS_SHOWN.get()) {
            say_goodbye(says, mouth, End::DisplayGone);
        }
    }
    let _ = TO.set((says.clone(), mouth));
    IS_SHOWN.set(true);
    // SAFETY: the function lives as long as the program, and it may be called at any time.
    unsafe { libc::atexit(ends) };
}

#[cfg(not(target_os = "macos"))]
type Dots = Surface<Rc<Window>, Rc<Window>>;
#[cfg(not(target_os = "macos"))]
type Display = Context<Rc<Window>>;

struct App {
    title: String,
    says: tokio::sync::mpsc::Sender<Say>,
    mouth: &'static Mouth,
    face: Face,
    scene: Scene,
    /// Also while it is put away. Then it has none on Windows.
    size: PhysicalSize<u32>,
    decoder: Decoder,
    fit: Fit,
    /// What was drawn last, and how large the picture was.
    drawn: Option<(Scene, Option<(u16, u16)>)>,
    /// What was new then and before, the newest first. `None`: all of it.
    changes: VecDeque<Option<Vec<Area>>>,
    answers: Answers,
    show_all: Option<Instant>,
    pointer: Seen,
    /// The word on the card before the first picture.
    before: &'static str,
    screens: Choice,
    /// The word behind the name, while there is a picture.
    state: &'static str,
    screen: Option<(Rc<Window>, Dots)>,
    #[cfg(not(target_os = "macos"))]
    display: Option<Display>,
    /// The number of a picture that is complete, but not drawn.
    new: Option<u32>,
    is_quiet: bool,
    /// The other display, to save power.
    is_off: bool,
    /// Nobody sees it any more, and nothing counts that still comes.
    is_over: bool,
    /// The service knows that there is something to see.
    is_drawing: bool,
    is_covered: bool,
    is_seen: bool,
    /// The desktop gives none, so our bar moves and closes the view, and its edges change the size.
    is_title_bar: bool,
    is_x11: bool,
    /// The system makes a picture larger, for nearly nothing.
    can_stretch: bool,
    #[cfg(target_os = "macos")]
    rests_at: Option<Instant>,
    #[cfg(target_os = "macos")]
    green: objc2::rc::Retained<mac::Green>,
    /// Read before the fence, where the desktop does not draw them itself.
    #[cfg(target_os = "linux")]
    pointers: Vec<(CursorIcon, winit::window::CustomCursor)>,
    icon: CursorIcon,
    /// In full screen.
    bar_until: Option<Instant>,
    /// When to find out whether anybody can see it.
    look_at: Option<Instant>,
    hand: Hand,
    is_shift: bool,
    failed: Option<End>,
}

/// Which of several screens is shown.
#[derive(Default)]
struct Choice {
    /// Counts from a picture that is not there yet.
    news: Option<Screens>,
    /// The other end has not answered yet. It shows that one or another, or it stays.
    asked: Option<u8>,
    /// Was pressed meanwhile. Only the last one counts.
    wish: Option<u8>,
    /// The last picture that is complete.
    picture: u32,
}

/// The pointer of the other screen.
#[derive(Default)]
struct Seen {
    /// Not taken yet, as the last one was drawn a moment ago.
    newest: Option<Arc<Newest>>,
    /// When it may be taken, and how long that is from one time to the next.
    next: Option<Instant>,
    every: Duration,
    place: Option<(u16, u16)>,
    shape: Option<Rc<Shape>>,
    /// By how much its shape was made smaller or larger for the scene.
    share: f64,
}

impl Seen {
    fn take(&mut self, now: Instant) {
        let Some(newest) = self.newest.take() else {
            return;
        };
        self.next = Some(now + self.every);
        let (place, shape) = newest.take();
        self.place = place.unwrap_or(self.place);
        if let Some(shape) = shape {
            (self.shape, self.share) = (Some(Rc::new(shape)), 0.0);
        }
    }

    /// Its place and its shape on a picture in another size. On a smaller one it stays as large as a pointer is on this
    /// screen, and it grows with a larger one.
    fn prepare(&mut self, scene: &mut Scene, all: &Picture, shown: &Picture, scale: f64) {
        let part = f64::from(shown.width) / f64::from(all.width);
        let one = |at: u16, all: u16, shown: u16| {
            let at = (u32::from(at) * 2 + 1) * u32::from(shown) / (u32::from(all) * 2);
            at.min(u32::from(shown) - 1) as u16
        };
        let place = |(x, y)| {
            (
                one(x, all.width, shown.width),
                one(y, all.height, shown.height),
            )
        };
        scene.pointer = self.place.map(place);
        let share = if part < 1.0 {
            part.max((scale * 120.0 / f64::from(all.scale)).min(1.0))
        } else {
            part.min(MOST_POINTER)
        };
        if (share - self.share).abs() > f64::EPSILON {
            self.share = share;
            scene.shape = self.shape.as_ref().map(|shape| in_size(shape, share));
        }
    }
}

/// All of the picture and the bar above it, as large as it is for a person over there, but only on a part of the screen.
fn first_size(
    picture: &Picture,
    scale: f64,
    screen: PhysicalSize<u32>,
    bar: i32,
) -> PhysicalSize<u32> {
    let grows = scale * 120.0 / f64::from(picture.scale);
    let one = |length: u16, screen: u32, bar: i32| {
        let most = (f64::from(screen) * OF_SCREEN) as i32 - bar;
        most.min((f64::from(length) * grows).round() as i32)
    };
    let all = (picture.width.into(), picture.height.into());
    let room = (
        one(picture.width, screen.width, 0),
        one(picture.height, screen.height, bar),
    );
    let (width, height) = fit::size(all, room).unwrap_or(all);
    PhysicalSize::new(width as u32, (height + bar) as u32)
}

fn in_size(shape: &Rc<Shape>, share: f64) -> Rc<Shape> {
    if (share - 1.0).abs() < f64::EPSILON || shape.width == 0 || shape.height == 0 {
        return shape.clone();
    }
    let one = |side: u16| (f64::from(side) * share).round().max(1.0) as u16;
    let (width, height) = (one(shape.width), one(shape.height));
    // One dot becomes several: then it is the middle of them.
    let middle = if share > 1.0 { share / 2.0 } else { 0.0 };
    let hot = |at: u16, side: u16| ((f64::from(at) * share + middle) as u16).min(side - 1);
    let sides = |width: u16, height: u16| (i32::from(width), i32::from(height));
    Rc::new(Shape {
        width,
        height,
        hot_x: hot(shape.hot_x, width),
        hot_y: hot(shape.hot_y, height),
        pixels: resized(
            &shape.pixels,
            sides(shape.width, shape.height),
            sides(width, height),
        ),
    })
}

impl App {
    fn new(face: Face, says: tokio::sync::mpsc::Sender<Say>, mouth: &'static Mouth) -> Self {
        Self {
            title: String::new(),
            says,
            mouth,
            face,
            scene: Scene {
                has_bar: true,
                ..Scene::default()
            },
            size: PhysicalSize::default(),
            decoder: Decoder::new(),
            fit: Fit::default(),
            drawn: None,
            changes: VecDeque::new(),
            answers: Answers::new(Instant::now()),
            show_all: None,
            pointer: Seen::default(),
            before: "waiting",
            screens: Choice::default(),
            state: "looking",
            screen: None,
            #[cfg(not(target_os = "macos"))]
            display: None,
            new: None,
            is_quiet: false,
            is_off: false,
            is_over: false,
            is_drawing: false,
            is_covered: false,
            is_seen: true,
            is_title_bar: false,
            is_x11: false,
            can_stretch: false,
            #[cfg(target_os = "macos")]
            rests_at: None,
            #[cfg(target_os = "macos")]
            green: mac::Green::new(),
            #[cfg(target_os = "linux")]
            pointers: Vec::new(),
            icon: CursorIcon::Default,
            bar_until: None,
            look_at: None,
            hand: Hand::default(),
            is_shift: false,
            failed: None,
        }
    }

    fn open(&mut self, events: &ActiveEventLoop) -> Result<(), Box<dyn std::error::Error>> {
        let wanted = Window::default_attributes()
            .with_title(&self.title)
            .with_inner_size(FIRST_SIZE)
            .with_min_inner_size(SMALLEST);
        #[cfg(target_os = "linux")]
        let wanted = {
            use winit::platform::wayland::WindowAttributesExtWayland;
            // The desktop finds the icon and the name by this.
            wanted.with_name(APP_ID, "view").with_window_icon(icon())
        };
        #[cfg(windows)]
        let wanted = {
            use winit::platform::windows::{IconExtWindows, WindowAttributesExtWindows};
            // The one of the program itself: 1 in `packaging/windows.rs`.
            let icon = || winit::window::Icon::from_resource(1, None).ok();
            wanted.with_window_icon(icon()).with_taskbar_icon(icon())
        };
        // The yellow one needs the Dock itself, which the fence keeps away. Command and H hides the app.
        #[cfg(target_os = "macos")]
        let wanted = wanted.with_enabled_buttons(!winit::window::WindowButtons::MINIMIZE);
        let window = Rc::new(events.create_window(wanted)?);
        // Around ours there would be a frame of `winit` itself. The system's own title bar does not count as ours.
        #[cfg(target_os = "linux")]
        {
            let is_wayland = is_wayland(events);
            (self.is_x11, self.answers.count) = (!is_wayland, is_wayland);
            if is_wayland && window.outer_size() != window.inner_size() {
                window.set_decorations(false);
                self.is_title_bar = true;
            }
        }
        #[cfg(target_os = "macos")]
        let surface = Dots::new(&window).ok_or("no view")?;
        #[cfg(not(target_os = "macos"))]
        let surface = Surface::new(
            self.display.insert(Context::new(window.clone())?),
            window.clone(),
        )?;
        #[cfg(target_os = "linux")]
        let mut surface = surface;
        // Behind the fence X11 gives no more memory for a larger picture, and no other pointer. What is not used costs none.
        #[cfg(target_os = "linux")]
        if self.is_x11 {
            let screens = events.available_monitors().map(|screen| {
                let (at, size) = (screen.position(), screen.size());
                let end = |at: i32, size: u32| size.saturating_add_signed(at);
                (end(at.x, size.width), end(at.y, size.height))
            });
            let largest = screens.fold(ROOM, |most, end| (most.0.max(end.0), most.1.max(end.1)));
            if let (Some(width), Some(height)) =
                (largest.0.try_into().ok(), largest.1.try_into().ok())
            {
                surface.resize(width, height)?;
            }
            window.set_cursor(CursorIcon::Pointer);
            window.set_cursor(CursorIcon::Default);
        }
        #[cfg(target_os = "macos")]
        {
            mac::takes_no_text(&window);
            self.green.takes(&window);
            self.can_stretch = true;
        }
        let size = window.inner_size();
        self.face.set_scale(window.scale_factor());
        self.screen = Some((window, surface));
        self.resize(size);
        Ok(())
    }

    fn end(&mut self, end: End) {
        if std::mem::replace(&mut self.is_over, true) {
            return;
        }
        if let Some((window, _)) = &self.screen {
            window.set_visible(false);
        }
        let (says, mouth) = (self.says.clone(), self.mouth);
        std::thread::spawn(move || leave(&says, mouth, end));
    }

    fn redraw(&self) {
        self.answers.ask(Instant::now());
        if let Some((window, _)) = &self.screen {
            window.request_redraw();
        }
    }

    fn resize(&mut self, size: PhysicalSize<u32>) {
        (self.scene.width, self.scene.height) = (size.width as i32, size.height as i32);
        if size.width > 0 && size.height > 0 {
            self.size = size;
        }
        // Whoever leaves it may do so with the means of the system.
        let is_full = self.is_full(size);
        if is_full != self.scene.is_full {
            self.scene.is_full = is_full;
            self.scene.focus = None;
            self.bar_until = is_full.then(|| Instant::now() + STAYS);
            #[cfg(target_os = "macos")]
            if let Some(window) = self.window().filter(|_| !is_full) {
                self.green.takes(window);
            }
        }
        self.find_out();
        self.redraw();
    }

    fn scale_to(&mut self, scale: f64) {
        self.face.set_scale(scale);
        self.drawn = None;
        self.redraw();
    }

    fn is_full(&self, size: PhysicalSize<u32>) -> bool {
        let Some(window) = self.window().filter(|window| is_full(window)) else {
            return false;
        };
        // On X11 `winit` does not hear that the desktop has ended it, or never began it.
        let covers =
            |screen: PhysicalSize<u32>| size.width >= screen.width && size.height >= screen.height;
        if self.is_x11 && window.current_monitor().is_some_and(|m| !covers(m.size())) {
            if self.scene.is_full {
                window.set_fullscreen(None);
            }
            return false;
        }
        true
    }

    fn window(&self) -> Option<&Window> {
        self.screen.as_ref().map(|(window, _)| &**window)
    }

    /// Tells the other end whether anybody can see it.
    fn find_out(&mut self) {
        let is_small = self
            .window()
            .is_some_and(|w| w.is_minimized() == Some(true));
        let is_nothing = self.scene.width == 0 || self.scene.height == 0;
        let is_seen = !self.is_covered && !is_small && !is_nothing;
        if is_seen != self.is_seen {
            self.is_seen = is_seen;
            let _ = self.says.try_send(Say::Tell(FromView::Seen(is_seen)));
            self.redraw();
        }
    }

    fn draw(&mut self) -> Result<(), End> {
        if self.scene.all().is_empty() {
            return Ok(());
        }
        let now = Instant::now();
        if !self.can_be_seen(now) {
            return Ok(());
        }
        #[cfg(not(target_os = "macos"))]
        let is_alone = self.answers.is_alone();
        let Some((shown, show_all)) = self.step(&Instant::now) else {
            return Ok(());
        };
        let Some((window, surface)) = &mut self.screen else {
            return Ok(());
        };
        #[cfg(not(target_os = "macos"))]
        let gone = |_| End::DisplayGone;
        // A desktop that does not show the view may keep the memory of both pictures before, as KDE does, and to wait for that
        // would stop everything. So this one gets memory of its own. The old one stays until the new one is out. On a Mac
        // nothing waits for such memory.
        #[cfg(not(target_os = "macos"))]
        let _old = (self.display.as_ref().filter(|_| is_alone))
            .map(|display| Surface::new(display, window.clone()).map_err(gone))
            .transpose()?
            .map(|new| std::mem::replace(surface, new));
        if show_all {
            // It may be another screen now.
            let rate = window
                .current_monitor()
                .and_then(|m| m.refresh_rate_millihertz());
            let rate = rate.map_or(SHOWN, |rate| f64::from(rate) / 1000.0);
            // A little less, so that no picture of the screen is missed.
            self.pointer.every = Duration::from_secs_f64(0.9 / rate.clamp(30.0, 500.0));
        }
        let picture = self.decoder.picture().map(|all| self.fit.shown(all));
        #[cfg(target_os = "macos")]
        {
            let picture = (picture, self.fit.needs_the_system());
            let new = (!show_all).then_some(&*shown);
            surface.draw(&self.face, &self.scene, picture, new)?;
        }
        #[cfg(not(target_os = "macos"))]
        {
            let side = |length: i32| NonZeroU32::new(length as u32).unwrap_or(NonZeroU32::MIN);
            let (width, height) = (side(self.scene.width), side(self.scene.height));
            surface.resize(width, height).map_err(gone)?;
            let mut dots = surface.buffer_mut().map_err(gone)?;
            for area in missing(&self.changes, dots.age().into(), self.scene.all()) {
                self.face.draw(&self.scene, picture, &mut dots, area);
            }
            window.pre_present_notify();
            let shown: Vec<Rect> = shown.iter().filter_map(|area| rect(*area)).collect();
            dots.present_with_damage(&shown).map_err(gone)?;
        }
        self.has_shown(show_all, now);
        Ok(())
    }

    fn draw_or_end(&mut self, events: &ActiveEventLoop) {
        if self.draw().is_err() {
            self.failed = Some(End::DisplayGone);
            events.exit();
        }
    }

    fn look_for_display(&mut self, now: Instant) {
        if self.answers.count {
            let is_on = self.window().is_some_and(|w| w.current_monitor().is_some());
            self.answers.is_on_display(is_on, now);
        }
    }

    /// Now that the desktop wants it drawn.
    fn can_be_seen(&mut self, now: Instant) -> bool {
        if self.answers.count {
            // It has just answered. That is enough, unless it says that the view is on no display.
            self.look_for_display(now);
            self.is_covered = self.answers.is_away();
        }
        // On X11 the display has to answer that, so not for each move of the mouse.
        if !self.is_seen || self.show_all.is_none_or(|then| then <= now) {
            self.find_out();
        }
        self.is_seen
    }

    /// What is new on the screen, and whether all of it is shown. `None`: nothing.
    fn step(&mut self, clock: &dyn Fn() -> Instant) -> Option<(Vec<Area>, bool)> {
        let now = clock();
        let mut change = self.prepare(now, clock);
        let is_alone = self.answers.is_alone();
        let is_asked = self.answers.may_draw(now);
        if (is_alone || self.answers.is_due(now))
            && let Some(nothing) = change.as_mut().filter(|change| change.is_empty())
        {
            nothing.push(DOT);
        }
        // Somebody else wants to see it, or it is time.
        let show_all =
            !is_asked || change.is_none() || self.show_all.is_some_and(|then| then <= now);
        if !show_all && change.as_ref().is_some_and(Vec::is_empty) {
            self.is_drawn();
            return None;
        }
        let shown = change.clone().filter(|_| !show_all);
        self.changes.push_front(change);
        self.changes.truncate(BEFORE);
        Some((shown.unwrap_or_else(|| vec![self.scene.all()]), show_all))
    }

    fn has_shown(&mut self, all: bool, now: Instant) {
        self.answers.has_drawn();
        let keeps = !cfg!(windows) && !self.is_x11;
        #[cfg(target_os = "macos")]
        {
            self.rests_at = Some(now + RESTS);
        }
        self.show_all = (!all && !keeps).then(|| self.show_all.unwrap_or(now + ALL));
        self.is_drawn();
    }

    fn is_drawn(&mut self) {
        if let Some(number) = self.new.take() {
            let _ = self.says.try_send(Say::Tell(FromView::Drawn(number)));
            self.is_there();
        }
    }

    /// Everything in the scene, before it is drawn. Says what looks different from the last time: `None` is all of it.
    fn prepare(&mut self, now: Instant, clock: &dyn Fn() -> Instant) -> Option<Vec<Area>> {
        let is_wanted =
            self.scene.focus.is_some() || self.bar_until.is_some_and(|until| now < until);
        self.scene.has_bar = !self.scene.is_full || is_wanted;
        let picture = self.decoder.picture();
        (self.scene.says, self.scene.card) = match (self.is_quiet, picture) {
            (true, Some(_)) => ("not_here", Some("silent")),
            // That sentence speaks of an old picture, and there is none.
            (true, None) => ("not_here", Some(self.before)),
            (false, _) if self.is_off => ("", Some("screen_off")),
            (false, Some(_)) => (self.state, None),
            (false, None) => ("", Some(self.before)),
        };
        // The mark changes together with the picture.
        let last = self.screens.picture;
        let is_there = |new: &mut Screens| last.wrapping_sub(new.picture) as i32 >= 0;
        if let Some(new) = self.screens.news.take_if(is_there) {
            self.scene.screens = Some((new.shown, new.of));
        }
        let mut news = Some(Vec::new());
        let mut shown = None;
        if let Some(all) = picture {
            let room = self.face.room(&self.scene);
            let room = (room.width, room.height);
            let size = (all.width.into(), all.height.into());
            let other = fit::size(size, room);
            self.scene.has_sizes = other.is_some();
            self.scene.grows = other.is_some_and(|other| fit::grows(size, other));
            self.scene.is_one = self.fit.is_one;
            // The card and the older picture below it are drawn in one.
            self.fit.is_stretched = self.can_stretch && self.scene.card.is_none();
            if !self.scene.has_sizes && self.scene.focus == Some(Button::Size) {
                self.scene.focus = None;
            }
            news = self.fit.prepare(all, room, clock);
            let fitted = self.fit.shown(all);
            self.pointer
                .prepare(&mut self.scene, all, fitted, self.face.scale());
            shown = Some(fitted);
        }
        let size = shown.map(|p| (p.width, p.height));
        let drawn = self.drawn.replace((self.scene.clone(), size));
        let mut areas = (drawn.as_ref())
            .and_then(|(old, size)| self.face.changed((old, *size), &self.scene, shown))?;
        let news = news?.into_iter();
        if let Some(shown) = shown {
            areas.extend(news.map(|part| self.face.on_view(&self.scene, shown, part)));
        }
        areas.retain(|area| !area.is_empty());
        Some(areas)
    }

    fn part(&mut self, bytes: Vec<u8>, now: Instant) {
        let is_first = self.decoder.picture().is_none();
        match self.decoder.take(now, bytes) {
            Err(_) => self.end(End::Broken),
            Ok(None) => {}
            Ok(Some(drawn)) => {
                self.fit.hear(&drawn);
                self.new = Some(drawn.picture);
                self.screens.picture = drawn.picture;
                if is_first {
                    self.fit();
                }
                self.redraw();
            }
        }
    }

    fn is_there(&mut self) {
        if !std::mem::replace(&mut self.is_drawing, true) {
            self.mouth.say(&FromMedia::Drawing);
        }
    }

    /// The first picture says how large the view should be. Later its size is the matter of whoever looks.
    fn fit(&mut self) {
        let (Some(window), Some(picture)) = (self.window(), self.decoder.picture()) else {
            return;
        };
        let Some(monitor) = window.current_monitor() else {
            return;
        };
        let screen = monitor.size();
        if self.scene.is_full || window.is_maximized() {
            return;
        }
        let size = first_size(picture, self.face.scale(), screen, self.face.bar());
        let at_once = window.request_inner_size(size);
        // It grew to the right and down. On Wayland only the desktop decides where it is.
        let middle =
            |start: i32, screen: u32, size: u32| start + screen.saturating_sub(size) as i32 / 2;
        window.set_outer_position(PhysicalPosition::new(
            middle(monitor.position().x, screen.width, size.width),
            middle(monitor.position().y, screen.height, size.height),
        ));
        // Then no event tells of it.
        if let Some(size) = at_once {
            self.resize(size);
        }
    }

    fn press(&mut self, button: Button) {
        match button {
            Button::Close => self.end(End::Closed),
            Button::FullScreen => self.full_screen(!self.scene.is_full),
            Button::Size => self.look_closer(!self.fit.is_one),
            Button::Screens => self.next_screen(),
        }
    }

    /// Often one after the other: each press goes on by one, whatever is there already.
    fn next_screen(&mut self) {
        let Some((shown, of)) = self.scene.screens else {
            return;
        };
        let all = &mut self.screens;
        let coming = all.news.map(|news| news.shown);
        let last = all.wish.or(all.asked).or(coming).unwrap_or(shown);
        all.wish = Some(last % of + 1);
        self.ask_for_screen();
    }

    /// Never two at once, so that the other end cannot have too many of them.
    fn ask_for_screen(&mut self) {
        let all = &mut self.screens;
        if all.asked.is_none() {
            all.asked = all.wish.take();
            if let Some(number) = all.asked {
                let _ = self.says.try_send(Say::Tell(FromView::Choose(number)));
            }
        }
    }

    /// Dot for dot, around the pointer of the other screen if there is one. Or all of the picture again.
    fn look_closer(&mut self, is: bool) {
        self.fit.is_one = is;
        if let Some(picture) = self.decoder.picture() {
            let room = self.face.room(&self.scene);
            let middle = (picture.width / 2, picture.height / 2);
            let at = self.pointer.place.unwrap_or(middle);
            self.scene.from = (
                i32::from(at.0) - room.width / 2,
                i32::from(at.1) - room.height / 2,
            );
        }
        self.move_by(0, 0);
        self.redraw();
    }

    /// Only a press of the person who looks comes here.
    fn full_screen(&self, is: bool) {
        let Some(window) = self.window() else {
            return;
        };
        // At once, and where the view is. Otherwise macOS would move it to a desktop of its own first.
        #[cfg(target_os = "macos")]
        winit::platform::macos::WindowExtMacOS::set_simple_fullscreen(window, is);
        #[cfg(not(target_os = "macos"))]
        {
            // The desktop may have begun or ended it. Then `winit` believes something else, and would do nothing.
            if is && self.is_x11 {
                window.set_fullscreen(None);
            }
            window.set_fullscreen(is.then_some(Fullscreen::Borderless(None)));
        }
    }

    fn key(&mut self, key: &Key, repeats: bool) {
        let step = (STEP * self.scale()) as i32;
        match key {
            Key::Named(NamedKey::Escape) if self.scene.is_full => self.full_screen(false),
            Key::Named(NamedKey::Escape) => self.scene.focus = None,
            Key::Named(NamedKey::Tab) => {
                let all = Face::buttons(&self.scene);
                let now = all.iter().position(|b| Some(*b) == self.scene.focus);
                let last = all.len() - 1;
                let next = match (now, self.is_shift) {
                    (None, false) => 0,
                    (None, true) => last,
                    (Some(now), false) => (now + 1) % all.len(),
                    (Some(now), true) => now.checked_sub(1).unwrap_or(last),
                };
                self.scene.focus = Some(all[next]);
            }
            Key::Named(NamedKey::Enter | NamedKey::Space) => {
                if let Some(button) = self.scene.focus.filter(|_| !repeats) {
                    self.press(button);
                }
            }
            Key::Named(NamedKey::ArrowLeft) => self.move_by(-step, 0),
            Key::Named(NamedKey::ArrowRight) => self.move_by(step, 0),
            Key::Named(NamedKey::ArrowUp) => self.move_by(0, -step),
            Key::Named(NamedKey::ArrowDown) => self.move_by(0, step),
            _ => return,
        }
        self.redraw();
    }

    /// Only the newest place counts. Whatever comes too early waits, and gives way to a newer one.
    fn pointer_moves(&mut self, now: Instant) {
        if self.pointer.newest.is_some() && self.pointer.next.is_none_or(|next| next <= now) {
            self.pointer.take(now);
            self.redraw();
        }
    }

    fn move_by(&mut self, x: i32, y: i32) {
        // In the size of the view all of it is there already.
        if let Some(picture) = self.decoder.picture().filter(|_| self.fit.is_one) {
            self.face.move_by(&mut self.scene, picture, (x, y));
            self.redraw();
        }
    }

    fn scale(&self) -> f64 {
        self.window().map_or(1.0, Window::scale_factor)
    }

    fn pointer_at(&mut self, place: PhysicalPosition<f64>) {
        if let Some((x, y)) = self.hand.moves((place.x as i32, place.y as i32)) {
            return self.move_by(x, y);
        }
        let hover = self.face.hit(&self.scene, self.hand.at);
        if hover != self.scene.hover {
            self.scene.hover = hover;
            self.redraw();
        }
        // In full screen it comes at the edge, and stays while the pointer is on it.
        let reach = if self.scene.has_bar {
            self.face.bar()
        } else {
            1
        };
        if self.scene.is_full && self.hand.at.1 < reach {
            self.bar_until = Some(Instant::now() + STAYS);
            if !self.scene.has_bar {
                self.redraw();
            }
        }
        let icon = match self.edge() {
            Some(edge) => edge.into(),
            None if hover.is_some() => CursorIcon::Pointer,
            None => CursorIcon::Default,
        };
        if std::mem::replace(&mut self.icon, icon) != icon {
            self.show_pointer();
        }
    }

    fn show_pointer(&self) {
        let Some(window) = self.window() else {
            return;
        };
        #[cfg(target_os = "linux")]
        if let Some((_, own)) = self.pointers.iter().find(|(icon, _)| *icon == self.icon) {
            return window.set_cursor(own.clone());
        }
        window.set_cursor(self.icon);
    }

    fn edge(&self) -> Option<ResizeDirection> {
        if !self.is_title_bar || self.scene.is_full {
            return None;
        }
        edge(
            self.hand.at,
            (self.scene.width, self.scene.height),
            (EDGE * self.scale()) as i32,
        )
    }

    fn click(&mut self) {
        if let Some(button) = self.face.hit(&self.scene, self.hand.at) {
            return self.press(button);
        }
        let Some(window) = self.window() else {
            return;
        };
        // Where the desktop cannot do it, it stays where it is.
        if let Some(edge) = self.edge() {
            let _ = window.drag_resize_window(edge);
        } else if self.scene.has_bar && self.hand.at.1 < self.face.bar() {
            if !self.scene.is_full {
                let _ = window.drag_window();
            }
        } else {
            self.hand.holds = true;
        }
    }
}

/// The pointer of whoever looks.
struct Hand {
    at: (i32, i32),
    /// It holds a picture that is too large.
    holds: bool,
}

impl Default for Hand {
    fn default() -> Self {
        Self {
            at: AWAY,
            holds: false,
        }
    }
}

impl Hand {
    /// By how much it moves the picture.
    fn moves(&mut self, to: (i32, i32)) -> Option<(i32, i32)> {
        let from = std::mem::replace(&mut self.at, to);
        self.holds.then(|| (from.0 - to.0, from.1 - to.1))
    }

    /// What it holds follows it outside, too.
    fn leaves(&mut self) {
        if !self.holds {
            self.at = AWAY;
        }
    }
}

/// What a buffer lacks that was drawn `age` times ago. 0: it has nothing that counts.
#[cfg(any(test, not(target_os = "macos")))]
fn missing(changes: &VecDeque<Option<Vec<Area>>>, age: usize, all: Area) -> Vec<Area> {
    let since: Option<Vec<_>> = changes.iter().take(age).map(Option::as_ref).collect();
    match since {
        Some(since) if (1..=changes.len()).contains(&age) => {
            since.into_iter().flatten().copied().collect()
        }
        _ => vec![all],
    }
}

#[cfg(not(target_os = "macos"))]
fn rect(area: Area) -> Option<Rect> {
    Some(Rect {
        x: area.x.try_into().ok()?,
        y: area.y.try_into().ok()?,
        width: NonZeroU32::new(area.width.try_into().ok()?)?,
        height: NonZeroU32::new(area.height.try_into().ok()?)?,
    })
}

fn edge((x, y): (i32, i32), (width, height): (i32, i32), near: i32) -> Option<ResizeDirection> {
    use ResizeDirection::{East, North, NorthEast, NorthWest, South, SouthEast, SouthWest, West};
    let (left, right) = (x < near, x >= width - near);
    let (top, bottom) = (y < near, y >= height - near);
    Some(match (left, right, top, bottom) {
        (true, _, true, _) => NorthWest,
        (true, _, _, true) => SouthWest,
        (_, true, true, _) => NorthEast,
        (_, true, _, true) => SouthEast,
        (true, ..) => West,
        (_, true, ..) => East,
        (_, _, true, _) => North,
        (_, _, _, true) => South,
        _ => return None,
    })
}

fn is_full(window: &Window) -> bool {
    #[cfg(target_os = "macos")]
    return winit::platform::macos::WindowExtMacOS::simple_fullscreen(window);
    #[cfg(not(target_os = "macos"))]
    window.fullscreen().is_some()
}

/// Also the name of the file with which a desktop on Wayland finds name and icon.
#[cfg(target_os = "linux")]
const APP_ID: &str = "deskweave";

/// X11 wants the dots. The file has 128 colours and then the number of one for each dot, from the 48 of `windows.ico`.
#[cfg(target_os = "linux")]
fn icon() -> Option<winit::window::Icon> {
    let file: &[u8; 128 * 4 + 48 * 48] = include_bytes!("../../../packaging/icon-48.bin");
    let (colours, dots) = file.split_at(128 * 4);
    let dots = dots
        .iter()
        .flat_map(|n| &colours[usize::from(*n) * 4..][..4]);
    winit::window::Icon::from_rgba(dots.copied().collect(), 48, 48).ok()
}

#[cfg(target_os = "linux")]
fn is_wayland(events: &ActiveEventLoop) -> bool {
    use winit::platform::wayland::ActiveEventLoopExtWayland;
    events.is_wayland()
}

/// What comes from outside, and the times.
impl App {
    /// It is time for something.
    fn wake(&mut self, now: Instant) {
        if self.look_at.is_some_and(|at| at <= now) {
            self.look_at = None;
            self.find_out();
        }
        self.look_for_display(now);
        self.answers.look(now);
        if self.answers.is_hidden(now) {
            self.is_covered = true;
            self.find_out();
        } else if self.answers.is_due(now) || self.answers.count && self.is_covered {
            self.redraw();
        }
        let is_due = |then: Option<Instant>| then.is_some_and(|then| then <= now);
        if is_due(self.show_all) || is_due(self.fit.sharp_at()) {
            self.redraw();
        }
        #[cfg(target_os = "macos")]
        if is_due(self.rests_at) {
            self.rests_at = None;
            if let Some((_, dots)) = &mut self.screen {
                dots.rest();
            }
        }
        if self.pointer.next.is_some_and(|next| next <= now) {
            self.pointer_moves(now);
        }
        if self.bar_until.is_some_and(|until| until <= now) {
            // Still on it? Then it stays.
            let is_on_it = self.scene.has_bar && (0..self.face.bar()).contains(&self.hand.at.1);
            self.bar_until = (self.scene.is_full && is_on_it).then(|| now + STAYS);
            self.redraw();
        }
    }

    /// When it wakes by itself. Without a time only something new wakes it.
    fn next(&self) -> Option<Instant> {
        let pointer = self.pointer.next.filter(|_| self.pointer.newest.is_some());
        // If it was asked for, it comes, or nobody can see the view. Nothing may wake us again and again until then.
        let draws =
            [self.show_all, self.fit.sharp_at()].map(|t| t.filter(|_| !self.answers.is_asked()));
        let answer = self.answers.next(self.is_covered).filter(|_| !self.is_over);
        let next = [
            self.look_at,
            self.bar_until,
            draws[0],
            draws[1],
            pointer,
            answer,
            #[cfg(target_os = "macos")]
            self.rests_at,
        ];
        next.into_iter().flatten().min()
    }

    fn hear(&mut self, new: News, now: Instant) {
        if self.is_over {
            return;
        }
        match new {
            News::Connected => {}
            News::Part(bytes, _room) => self.part(bytes, now),
            News::Quiet(is) => {
                self.is_quiet = is;
                self.redraw();
            }
            News::Pointer(newest) => {
                self.pointer.newest = Some(newest);
                self.pointer_moves(now);
            }
            News::Screens(new) => {
                (self.screens.news, self.screens.asked) = (Some(new), None);
                self.ask_for_screen();
                self.redraw();
            }
            News::Note(note) => {
                match note {
                    Note::DesktopAsks => self.before = "desktop_asks",
                    Note::Slow => self.state = "slow",
                    Note::Weak => self.state = "weak",
                    Note::Sharp => self.state = "looking",
                    Note::ScreenOff => {
                        self.is_off = true;
                        self.is_there();
                    }
                    Note::ScreenOn => self.is_off = false,
                }
                self.redraw();
            }
        }
    }
}

impl ApplicationHandler<News> for App {
    fn resumed(&mut self, events: &ActiveEventLoop) {
        if self.screen.is_none() && self.open(events).is_err() {
            self.failed = Some(End::DisplayGone);
            events.exit();
        }
    }

    fn new_events(&mut self, events: &ActiveEventLoop, cause: StartCause) {
        if !matches!(cause, StartCause::ResumeTimeReached { .. }) {
            return;
        }
        self.wake(Instant::now());
        if self.answers.is_alone() {
            self.draw_or_end(events);
        }
    }

    /// "Quit", and the end of the session: after this macOS ends the program without going back to `run`.
    #[cfg(target_os = "macos")]
    fn exiting(&mut self, _: &ActiveEventLoop) {
        leave(&self.says, self.mouth, self.failed.unwrap_or(End::Closed))
    }

    fn about_to_wait(&mut self, events: &ActiveEventLoop) {
        #[cfg(target_os = "macos")]
        if mac::was_pressed() {
            self.full_screen(!self.scene.is_full);
        }
        let next = self.next();
        events.set_control_flow(next.map_or(ControlFlow::Wait, ControlFlow::WaitUntil));
    }

    #[cfg_attr(not(target_os = "linux"), expect(unused_variables))]
    fn user_event(&mut self, events: &ActiveEventLoop, new: News) {
        // Everything is open, and now comes what somebody else has made.
        if matches!(new, News::Connected) && !self.is_over {
            #[cfg(target_os = "linux")]
            if is_wayland(events) {
                self.pointers = pointers::load(events, self.scale());
                self.show_pointer();
                // `winit` loads it only when there is a keyboard, and one may come later.
                let _ = xkbcommon_dl::xkbcommon_option();
            }
            if let Err(end) = process::fence(false) {
                self.end(end);
            }
        }
        self.hear(new, Instant::now());
    }

    fn window_event(&mut self, events: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => self.end(End::Closed),
            // On macOS only "Quit" does that.
            WindowEvent::Destroyed if cfg!(target_os = "macos") => self.end(End::Closed),
            WindowEvent::Destroyed => self.end(End::DisplayGone),
            WindowEvent::RedrawRequested => self.draw_or_end(events),
            WindowEvent::Resized(size) => self.resize(size),
            // Another screen, or this one was set anew. Its size comes with an event of its own.
            WindowEvent::ScaleFactorChanged {
                scale_factor,
                mut inner_size_writer,
            } => {
                // It keeps its size for the eye, but does not become larger than the screen. One that the system has
                // made as large as the screen gets its size from there.
                let is_full = self.scene.is_full;
                let screen = self
                    .window()
                    .filter(|window| is_full || !window.is_maximized())
                    .and_then(|window| window.current_monitor());
                if let Some(screen) = screen {
                    let grows = scale_factor / self.face.scale();
                    let one = |size: u32, most: u32| {
                        let size = (f64::from(size) * grows).round() as u32;
                        if is_full { most } else { size.min(most) }
                    };
                    let PhysicalSize { width, height } = self.size;
                    let most = screen.size();
                    let size = PhysicalSize::new(one(width, most.width), one(height, most.height));
                    // Whoever does not take it decides alone.
                    let _ = inner_size_writer.request_inner_size(size);
                }
                self.scale_to(scale_factor);
            }
            WindowEvent::Occluded(is) => {
                self.is_covered = is;
                self.find_out();
            }
            WindowEvent::Focused(is) => {
                self.find_out();
                self.look_at = (!is).then(|| Instant::now() + AFTER_FOCUS);
            }
            WindowEvent::ThemeChanged(theme) => {
                self.scene.is_dark = theme == Theme::Dark;
                self.redraw();
            }
            WindowEvent::ModifiersChanged(keys) => self.is_shift = keys.state().shift_key(),
            // X11 also tells which keys were down when the view came to the front: those were meant for another program.
            WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } if event.state == ElementState::Pressed => {
                self.key(&event.logical_key, event.repeat);
            }
            WindowEvent::CursorMoved { position, .. } => self.pointer_at(position),
            WindowEvent::CursorLeft { .. } => {
                self.hand.leaves();
                if self.scene.hover.take().is_some() {
                    self.redraw();
                }
            }
            WindowEvent::MouseInput {
                state,
                button: MouseButton::Left,
                ..
            } => match state {
                ElementState::Pressed => self.click(),
                ElementState::Released => self.hand.holds = false,
            },
            WindowEvent::MouseWheel { delta, .. } => {
                let (x, y) = match delta {
                    MouseScrollDelta::LineDelta(x, y) => {
                        let step = STEP * self.scale();
                        (f64::from(x) * step, f64::from(y) * step)
                    }
                    MouseScrollDelta::PixelDelta(by) => (by.x, by.y),
                };
                self.move_by(-x as i32, -y as i32);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod rounds;
#[cfg(all(test, windows))]
mod scaled;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn at_first_the_whole_view_is_on_the_screen() {
        for (of, theirs, own, at, bar, expected) in [
            // Limited by the width of the screen, by its height, and not at all.
            ((1920, 1080), 120, 1.0, (1600, 1000), 48, (1440, 858)),
            ((1920, 1080), 120, 1.0, (2400, 1000), 48, (1515, 900)),
            ((1920, 1080), 240, 2.0, (2400, 1000), 96, (1429, 900)),
            ((640, 400), 150, 1.25, (1600, 1000), 60, (640, 460)),
            // As large for the eye as over there: on a finer screen, and on a coarser one.
            ((1920, 1080), 120, 2.0, (3584, 2240), 96, (3225, 1910)),
            ((1280, 720), 120, 2.0, (3584, 2240), 96, (2560, 1536)),
            ((3840, 2160), 240, 1.0, (2560, 1440), 48, (1920, 1128)),
            // The largest and the smallest scale that can come.
            ((1920, 1080), 1, 8.0, (1600, 1000), 48, (1440, 858)),
            ((1920, 1080), 1200, 0.5, (1600, 1000), 48, (96, 102)),
        ] {
            let picture = screen(of.0, of.1, theirs);
            let size = first_size(&picture, own, PhysicalSize::from(at), bar);
            assert_eq!((size.width, size.height), expected, "{of:?} on {at:?}");
        }
    }

    /// In full screen it is in the middle of the whole display, and the bar lies over it. Else it begins below the bar.
    #[test]
    fn the_picture_begins_where_it_should() {
        for (scale, bar) in [(1.0, 48), (1.25, 60), (1.5, 72), (2.0, 96)] {
            let mut face = face::tests::face();
            face.set_scale(scale);
            let mut scene = Scene {
                width: 1920,
                height: 1200,
                has_bar: true,
                ..Scene::default()
            };
            let picture = |height| Picture {
                width: 1920,
                height,
                scale: 120,
                pixels: vec![0x12_3456; 1920 * usize::from(height)],
            };
            let first = |scene: &Scene, picture: &Picture| {
                let mut dots = vec![0; 1920 * 1200];
                face.draw(scene, Some(picture), &mut dots, scene.all());
                let rows = dots.chunks(1920);
                let is = |row: &&[u32]| row[900] == 0x12_3456;
                (
                    rows.clone().position(|row| is(&row)),
                    rows.filter(is).count(),
                )
            };
            let all = (1200 - bar) as u16;
            let begins = |is| (Some(is), usize::from(all));
            assert_eq!(first(&scene, &picture(all)), begins(bar), "{scale}");
            scene.is_full = true;
            let covered = 1080 + 60 - bar.max(60);
            assert_eq!(first(&scene, &picture(1080)), (Some(bar.max(60)), covered));
            scene.has_bar = false;
            assert_eq!(first(&scene, &picture(1080)), (Some(60), 1080), "{scale}");
        }
    }

    #[test]
    fn a_pointer_of_another_size_points_with_its_tip() {
        let shape = |hot_x, hot_y| {
            Rc::new(Shape {
                width: 48,
                height: 30,
                hot_x,
                hot_y,
                pixels: vec![0; 48 * 30],
            })
        };
        for (tip, share, expected) in [
            ((24, 15), 0.5, (12, 7)),
            ((40, 2), 0.25, (10, 0)),
            ((47, 29), 0.02, (0, 0)),
            ((24, 15), 1.0, (24, 15)),
            // One dot became two or three, and it points at the middle of them.
            ((24, 15), 2.0, (49, 31)),
            ((0, 29), 3.0, (1, 88)),
        ] {
            let small = in_size(&shape(tip.0, tip.1), share);
            assert_eq!((small.hot_x, small.hot_y), expected, "{tip:?} {share}");
        }
    }

    #[test]
    fn a_picture_follows_the_hand_past_the_edge() {
        let mut hand = Hand::default();
        assert_eq!(hand.at, AWAY, "it may never have been there");
        assert_eq!(Hand::default().moves((-5, -5)), None);
        assert_eq!(hand.moves((10, 20)), None);
        hand.holds = true;
        hand.leaves();
        assert_eq!(hand.moves((-5, 25)), Some((15, -5)));
        hand.holds = false;
        hand.leaves();
        assert_eq!(hand.moves((30, 40)), None);
        hand.holds = true;
        assert_eq!(hand.moves((31, 41)), Some((-1, -1)));
    }

    #[test]
    fn a_buffer_gets_all_that_came_since() {
        let one = |x| Area {
            x,
            y: 0,
            width: 1,
            height: 1,
        };
        let all = one(99);
        let mut changes = VecDeque::from([Some(vec![one(3)]), Some(vec![one(2), one(1)]), None]);
        assert_eq!(missing(&changes, 1, all), [one(3)]);
        assert_eq!(missing(&changes, 2, all), [one(3), one(2), one(1)]);
        for age in [0, 3, 4, 255] {
            assert_eq!(missing(&changes, age, all), [all], "{age}");
        }
        changes.clear();
        assert_eq!(missing(&changes, 1, all), [all]);
    }

    fn screen(width: u16, height: u16, scale: u16) -> Picture {
        Picture {
            width,
            height,
            scale,
            pixels: Vec::new(),
        }
    }

    /// It points at the same thing, and is as large as a pointer is on this screen.
    #[test]
    fn the_other_pointer_fits_to_a_picture_of_another_size() {
        let shape = Shape {
            width: 48,
            height: 48,
            hot_x: 10,
            hot_y: 47,
            pixels: vec![0xff00_0000; 48 * 48],
        };
        let mut seen = Seen {
            shape: Some(Rc::new(shape)),
            ..Seen::default()
        };
        let mut scene = Scene::default();
        let shown = screen(1920, 1080, 240);
        for (of_other, own, side) in [
            (240, 1.0, 24),
            (120, 1.0, 48),
            (240, 2.0, 48),
            (180, 1.0, 32),
        ] {
            let all = screen(3840, 2160, of_other);
            for (at, should) in [
                ((0, 0), (0, 0)),
                ((3839, 2159), (1919, 1079)),
                ((1000, 501), (500, 250)),
            ] {
                seen.place = Some(at);
                seen.prepare(&mut scene, &all, &shown, own);
                assert_eq!(scene.pointer, Some(should));
            }
            let shape = scene.shape.as_ref().expect("it has one");
            assert_eq!((shape.width, shape.height), (side, side), "{of_other}");
            assert_eq!(shape.pixels.len(), usize::from(side).pow(2));
            assert!(shape.hot_x < side && shape.hot_y < side);
        }
        // On a larger one it points at the middle of what became of the dot, and is as large as all else.
        let all = screen(1920, 1080, 120);
        let shown = screen(3584, 2016, 120);
        for (at, should) in [
            ((0, 0), (0, 0)),
            ((1919, 1079), (3583, 2015)),
            ((1000, 500), (1867, 934)),
        ] {
            seen.place = Some(at);
            seen.prepare(&mut scene, &all, &shown, 2.0);
            assert_eq!(scene.pointer, Some(should));
        }
        assert_eq!(scene.shape.as_ref().map(|shape| shape.width), Some(90));
        // Nobody can make it so large that there is no memory for it.
        seen.prepare(&mut scene, &screen(1, 1, 120), &shown, 2.0);
        assert_eq!(scene.shape.as_ref().map(|shape| shape.width), Some(4 * 48));
        // Dot for dot it is as it came.
        seen.prepare(&mut scene, &shown, &shown, 1.0);
        assert_eq!(scene.shape.as_ref().map(|shape| shape.width), Some(48));
    }

    #[test]
    fn corners_come_before_edges() {
        let at = |place| edge(place, (300, 200), 6);
        assert_eq!(at((150, 100)), None);
        assert_eq!(at((0, 100)), Some(ResizeDirection::West));
        assert_eq!(at((299, 100)), Some(ResizeDirection::East));
        assert_eq!(at((150, 5)), Some(ResizeDirection::North));
        assert_eq!(at((150, 6)), None);
        assert_eq!(at((3, 3)), Some(ResizeDirection::NorthWest));
        assert_eq!(at((296, 197)), Some(ResizeDirection::SouthEast));
    }
}
