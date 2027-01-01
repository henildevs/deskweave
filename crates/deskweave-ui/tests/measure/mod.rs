// SPDX-License-Identifier: GPL-3.0-only
//! Opens a situation without a display, finds and measures its parts, and presses on them. For `drawn.rs` and `press.rs`.
use crate::made_up;
use deskweave_ui::state::{Known, Open, View, view};
use deskweave_ui::{App, Do, Look, Theme, show, window};
use i_slint_backend_testing::{ElementHandle, ElementQuery, mock_elapsed_time};
use slint::platform::{PointerEventButton::Left, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, PhysicalSize, SharedString};
use std::{cell::RefCell, collections::HashSet, rc::Rc, time::Duration};

/// The last one is the smallest window there is.
pub const SIZES: [(u32, u32); 6] = [
    (1400, 860),
    (1060, 640),
    (760, 620),
    (600, 680),
    (380, 680),
    (380, 480),
];

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub right: f32,
    pub bottom: f32,
}

impl Rect {
    pub fn of(e: &ElementHandle) -> Self {
        let (at, size) = (e.absolute_position(), e.size());
        Self {
            x: at.x,
            y: at.y,
            right: at.x + size.width,
            bottom: at.y + size.height,
        }
    }
    pub fn middle(&self) -> LogicalPosition {
        LogicalPosition::new((self.x + self.right) / 2.0, (self.y + self.bottom) / 2.0)
    }
}

pub fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 1.01
}

pub fn words_in(e: &ElementHandle) -> Option<String> {
    let words = e.query_descendants().match_inherits("Words").find_first()?;
    Some(words.accessible_label()?.to_string()).filter(|w| !w.is_empty())
}

pub fn contrast(a: [u8; 3], b: [u8; 3]) -> f32 {
    let light = |c: [u8; 3]| {
        let [r, g, b] = c.map(|v| {
            let v = f32::from(v) / 255.0;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        });
        0.2126 * r + 0.7152 * g + 0.0722 * b + 0.05
    };
    let (a, b) = (light(a), light(b));
    a.max(b) / a.min(b)
}

pub struct Case {
    pub app: App,
    pub name: &'static str,
    #[allow(dead_code)] // `drawn.rs` looks only at what is drawn
    pub view: View,
    pub what: String,
    pub w: f32,
    pub h: f32,
    /// The margin.
    pub m: f32,
    pub heard: Rc<RefCell<Vec<String>>>,
}

pub fn open(name: &'static str, theme: Theme, size: (u32, u32)) -> Case {
    let (known, open) = made_up::situation(name).expect("it is in the list");
    open_this(name, &known, &open, theme, size)
}

pub fn open_this(
    name: &'static str,
    known: &Known,
    open: &Open,
    theme: Theme,
    (w, h): (u32, u32),
) -> Case {
    thread_local!(static READY: () = made_up::without_a_display());
    READY.with(|()| ());
    let app = window().unwrap();
    app.global::<Look>().set_theme(theme);
    made_up::put_bar(&app, name);
    app.window().set_size(PhysicalSize::new(w, h));
    show(&app, view(known, open));
    app.show().unwrap();
    mock_elapsed_time(Duration::from_millis(600)); // so long nothing is accepted
    let heard = Rc::new(RefCell::new(Vec::new()));
    let (acts, places) = (heard.clone(), heard.clone());
    let on = app.global::<Do>();
    on.on_act(move |act, of| acts.borrow_mut().push(format!("{act:?} {of}")));
    on.on_placed(move |id, to| places.borrow_mut().push(format!("{id} {to:?}")));
    Case {
        app,
        name: made_up::page(name),
        view: view(known, open),
        what: format!("{name}-{theme:?}-{w}x{h}").to_lowercase(),
        w: w as f32,
        h: h as f32,
        m: match w {
            ..=740 => 18.0,
            741..=860 => 22.0,
            _ => 28.0,
        },
        heard,
    }
}

/// The drawing without a display never gives an app back. With the pages of all of them the memory would run out.
impl Drop for Case {
    fn drop(&mut self) {
        show(&self.app, View::default());
    }
}
impl Case {
    /// The search gives some elements twice. Two texts in the same place stay two.
    fn once(&self, found: impl Iterator<Item = ElementHandle>) -> Vec<ElementHandle> {
        let mut seen = HashSet::new();
        found
            .filter(|e| {
                seen.insert(format!(
                    "{:?} {:?} {:?} {:?}",
                    e.id(),
                    e.accessible_label(),
                    e.absolute_position(),
                    e.size()
                ))
            })
            .collect()
    }
    pub fn any(&self, kind: &str) -> Vec<ElementHandle> {
        let all = ElementQuery::from_root(&self.app).match_descendants();
        self.once(all.match_inherits(kind).find_all().into_iter())
    }
    pub fn by_id(&self, id: &str) -> Vec<ElementHandle> {
        self.once(ElementHandle::find_by_element_id(&self.app, id))
    }
    /// What can be reached. While a question stands over the page, only the question can.
    pub fn on_top(&self, kind: &str) -> Vec<ElementHandle> {
        let cards = self.by_id("QuestionView::card");
        let asks = !self.view.question.title.is_empty();
        assert_eq!(cards.len(), usize::from(asks), "{}", self.what);
        let Some(card) = cards.first() else {
            return self.any(kind);
        };
        let all = card.query_descendants().match_inherits(kind).find_all();
        self.once(all.into_iter())
    }
    /// The left edge of the side, if there is one.
    pub fn side(&self) -> f32 {
        match self.w {
            ..=740.0 => 0.0,
            ..=860.0 => self.w - 340.0,
            _ => self.w - 380.0,
        }
    }
    pub fn send(&self, event: WindowEvent) {
        self.app.window().dispatch_event(event);
    }
    pub fn key(&self, key: impl Into<SharedString>) {
        let text = key.into();
        self.send(WindowEvent::KeyPressed { text: text.clone() });
        self.send(WindowEvent::KeyReleased { text });
    }
    pub fn point(&self, position: LogicalPosition) {
        self.send(WindowEvent::PointerMoved { position });
    }
    pub fn down(&self, position: LogicalPosition) {
        self.point(position);
        let button = Left;
        self.send(WindowEvent::PointerPressed { position, button });
    }
    pub fn up(&self, position: LogicalPosition) {
        let button = Left;
        self.send(WindowEvent::PointerReleased { position, button });
    }
    pub fn click(&self, position: LogicalPosition) {
        self.down(position);
        self.up(position);
    }
    /// And what the app says to it.
    pub fn press(&self, position: LogicalPosition) -> Vec<String> {
        self.click(position);
        self.heard.take()
    }
}
