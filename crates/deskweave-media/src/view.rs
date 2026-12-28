// SPDX-License-Identifier: GPL-3.0-only

//! The view: it puts the parts together, draws them, and hears the person who looks. The network has a thread of its own.
//! While the system does not want a new picture, as when nobody can see the view, "Drawn" stays out, and the other end
//! takes no more pictures.

mod face;
#[cfg(target_os = "linux")]
mod pointers;

use std::num::NonZeroU32;
use std::rc::Rc;
use std::time::{Duration, Instant};

use deskweave_core::screen_line::FromMedia;
use softbuffer::{Context, Surface};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, MouseButton, MouseScrollDelta, StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, NamedKey};
use winit::window::{CursorIcon, Fullscreen, ResizeDirection, Theme, Window, WindowId};

use crate::end::End;
use crate::look::{News, Say};
use crate::message::{FromView, Note, Pointer};
use crate::tiles::Decoder;
use crate::{Mouth, View, process};
use face::{Button, Face, Scene};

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
    let events = EventLoop::with_user_event().build().map_err(gone)?;
    let proxy = events.create_proxy();
    view.begin(move |new| drop(proxy.send_event(new)));
    // A line end in a title does strange things on some desktops.
    let name: String = view.name.chars().filter(|c| !c.is_control()).collect();
    let mut app = App {
        title: format!("{name} - {}", deskweave_core::name!()),
        says: view.says.clone(),
        mouth: view.mouth,
        face,
        scene: Scene {
            has_bar: true,
            is_dark: view.dark,
            ..Scene::default()
        },
        decoder: Decoder::new(),
        before: "waiting",
        state: "looking",
        screen: None,
        new: None,
        is_quiet: false,
        is_off: false,
        is_over: false,
        is_drawing: false,
        is_covered: false,
        is_seen: true,
        is_title_bar: false,
        is_x11: false,
        #[cfg(target_os = "linux")]
        pointers: Vec::new(),
        icon: CursorIcon::Default,
        bar_until: None,
        look_at: None,
        hand: Hand::default(),
        is_shift: false,
        failed: None,
    };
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
    let _ = says.try_send(Say::End(end));
    std::thread::sleep(GOODBYE);
    mouth.say_end(end);
    std::process::exit(0)
}

type Dots = Surface<Rc<Window>, Rc<Window>>;

struct App {
    title: String,
    says: tokio::sync::mpsc::Sender<Say>,
    mouth: &'static Mouth,
    face: Face,
    scene: Scene,
    decoder: Decoder,
    /// The word on the card before the first picture.
    before: &'static str,
    /// The word behind the name, while there is a picture.
    state: &'static str,
    screen: Option<(Rc<Window>, Dots)>,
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

impl App {
    fn open(&mut self, events: &ActiveEventLoop) -> Result<(), Box<dyn std::error::Error>> {
        let wanted = Window::default_attributes()
            .with_title(&self.title)
            .with_inner_size(FIRST_SIZE)
            .with_min_inner_size(SMALLEST);
        #[cfg(target_os = "linux")]
        let wanted = {
            use winit::platform::wayland::WindowAttributesExtWayland;
            // The desktop finds the icon and the name by this.
            wanted.with_name(APP_ID, "view")
        };
        let window = Rc::new(events.create_window(wanted)?);
        // Around ours there would be a frame of `winit` itself. The system's own title bar does not count as ours.
        #[cfg(target_os = "linux")]
        if !is_wayland(events) {
            self.is_x11 = true;
        } else if window.outer_size() != window.inner_size() {
            window.set_decorations(false);
            self.is_title_bar = true;
        }
        let surface = Surface::new(&Context::new(window.clone())?, window.clone())?;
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
        let size = window.inner_size();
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
        if let Some((window, _)) = &self.screen {
            window.request_redraw();
        }
    }

    fn resize(&mut self, size: PhysicalSize<u32>) {
        (self.scene.width, self.scene.height) = (size.width as i32, size.height as i32);
        // Whoever leaves it may do so with the means of the system.
        let is_full = self.is_full(size);
        if is_full != self.scene.is_full {
            self.scene.is_full = is_full;
            self.scene.focus = None;
            self.bar_until = is_full.then(|| Instant::now() + STAYS);
        }
        self.find_out();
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

    fn draw(&mut self) -> Result<(), softbuffer::SoftBufferError> {
        let (Some(width), Some(height)) = (
            NonZeroU32::new(self.scene.width as u32),
            NonZeroU32::new(self.scene.height as u32),
        ) else {
            return Ok(());
        };
        self.find_out();
        let Some((window, surface)) = &mut self.screen else {
            return Ok(());
        };
        if !self.is_seen {
            return Ok(());
        }
        let now = Instant::now();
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
        surface.resize(width, height)?;
        let mut dots = surface.buffer_mut()?;
        // ponytail: all of it each time, 8 MB at 1920 x 1080. With `present_with_damage` only what changed, if a large
        // screen needs it.
        self.face.draw(&self.scene, picture, &mut dots);
        window.pre_present_notify();
        dots.present()?;
        if let Some(number) = self.new.take() {
            let _ = self.says.try_send(Say::Tell(FromView::Drawn(number)));
            self.is_there();
        }
        Ok(())
    }

    fn part(&mut self, bytes: Vec<u8>) {
        let is_first = self.decoder.picture().is_none();
        match self.decoder.take(Instant::now(), bytes) {
            Err(_) => self.end(End::Broken),
            Ok(None) => {}
            Ok(Some(drawn)) => {
                self.new = Some(drawn.picture);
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
        let most = |length: u32| (f64::from(length) * OF_SCREEN) as u32;
        let size = PhysicalSize::new(
            u32::from(picture.width).min(most(screen.width)),
            (u32::from(picture.height) + self.face.bar() as u32).min(most(screen.height)),
        );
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
        }
    }

    /// Only a press of the person who looks comes here.
    fn full_screen(&self, is: bool) {
        let Some(window) = self.window() else {
            return;
        };
        // At once, and where the view is. Otherwise macOS would move it to a desktop of its own first.
        #[cfg(target_os = "macos")]
        if window.fullscreen().is_none() {
            use winit::platform::macos::WindowExtMacOS;
            window.set_simple_fullscreen(is);
            return;
        }
        // The desktop may have begun or ended it. Then `winit` believes something else, and would do nothing.
        if is && self.is_x11 {
            window.set_fullscreen(None);
        }
        window.set_fullscreen(is.then_some(Fullscreen::Borderless(None)));
    }

    fn key(&mut self, key: &Key, repeats: bool) {
        let step = (STEP * self.scale()) as i32;
        match key {
            Key::Named(NamedKey::Escape) if self.scene.is_full => self.full_screen(false),
            Key::Named(NamedKey::Escape) => self.scene.focus = None,
            Key::Named(NamedKey::Tab) => {
                self.scene.focus = match (self.scene.focus, self.is_shift) {
                    (None, false) | (Some(Button::Close), _) => Some(Button::FullScreen),
                    (None, true) | (Some(Button::FullScreen), _) => Some(Button::Close),
                };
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

    fn move_by(&mut self, x: i32, y: i32) {
        if let Some(picture) = self.decoder.picture() {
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

/// On macOS the green button has a full screen of its own.
fn is_full(window: &Window) -> bool {
    #[cfg(target_os = "macos")]
    if winit::platform::macos::WindowExtMacOS::simple_fullscreen(window) {
        return true;
    }
    window.fullscreen().is_some()
}

#[cfg(target_os = "linux")]
const APP_ID: &str = "deskweave";

#[cfg(target_os = "linux")]
fn is_wayland(events: &ActiveEventLoop) -> bool {
    use winit::platform::wayland::ActiveEventLoopExtWayland;
    events.is_wayland()
}

impl ApplicationHandler<News> for App {
    fn resumed(&mut self, events: &ActiveEventLoop) {
        if self.screen.is_none() && self.open(events).is_err() {
            self.failed = Some(End::DisplayGone);
            events.exit();
        }
    }

    fn new_events(&mut self, _: &ActiveEventLoop, cause: StartCause) {
        if !matches!(cause, StartCause::ResumeTimeReached { .. }) {
            return;
        }
        let now = Instant::now();
        if self.look_at.is_some_and(|at| at <= now) {
            self.look_at = None;
            self.find_out();
        }
        if self.bar_until.is_some_and(|until| until <= now) {
            // Still on it? Then it stays.
            let is_on_it = self.scene.has_bar && (0..self.face.bar()).contains(&self.hand.at.1);
            self.bar_until = (self.scene.is_full && is_on_it).then(|| now + STAYS);
            self.redraw();
        }
    }

    fn about_to_wait(&mut self, events: &ActiveEventLoop) {
        let next = [self.look_at, self.bar_until].into_iter().flatten().min();
        events.set_control_flow(next.map_or(ControlFlow::Wait, ControlFlow::WaitUntil));
    }

    #[cfg_attr(not(target_os = "linux"), expect(unused_variables))]
    fn user_event(&mut self, events: &ActiveEventLoop, new: News) {
        if self.is_over {
            return;
        }
        match new {
            // Everything is open, and now comes what somebody else has made.
            News::Connected => {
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
            News::Part(bytes, _room) => self.part(bytes),
            News::Quiet(is) => {
                self.is_quiet = is;
                self.redraw();
            }
            News::Pointer(new, _room) => {
                match new {
                    Pointer::Place(at) => self.scene.pointer = at,
                    Pointer::Shape(shape) => self.scene.shape = Some(shape),
                }
                self.redraw();
            }
            News::Note(note) => {
                match note {
                    Note::DesktopAsks => self.before = "desktop_asks",
                    Note::Slow => self.state = "slow",
                    Note::Weak => self.state = "weak",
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

    fn window_event(&mut self, events: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => self.end(End::Closed),
            WindowEvent::Destroyed => self.end(End::DisplayGone),
            WindowEvent::RedrawRequested => {
                if self.draw().is_err() {
                    self.failed = Some(End::DisplayGone);
                    events.exit();
                }
            }
            WindowEvent::Resized(size) => self.resize(size),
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
mod tests {
    use super::*;

    #[test]
    fn a_picture_follows_the_hand_past_the_edge() {
        let mut hand = Hand::default();
        assert_eq!(hand.at, AWAY, "it may never have been there");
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
