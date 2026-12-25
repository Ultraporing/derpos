//! Widgets of the desktop: label, button, check box, radio buttons, toggle switch, segmented control, drop-down
//! list, list box, text field, spin button and tooltip. A widget keeps its own state and rectangle; the window that
//! owns it sets the rectangle (layout), hands it the pointer and the keys and asks it to draw. Nothing here indexes
//! without a check: a rectangle that is too small or a list that is empty draws less, it does not panic.
//!
//! Mouse: `press` is called for a left button press inside `hit`. Keyboard: the focused widget gets `key` (Tab is
//! the window's business). A widget answers with an `Ev`.

mod button;
mod checkbox;
mod dropdown;
mod label;
mod listbox;
mod radio;
mod scrollbar;
mod segmented;
mod spin;
mod textfield;
mod toggle;
mod tooltip;

pub use button::Button;
pub use checkbox::Checkbox;
pub use dropdown::Dropdown;
pub use label::{Label, big_text};
pub use listbox::{Item, ListBox};
pub use radio::RadioGroup;
pub use scrollbar::{Scrollbar, View, WHEEL_ROWS, WIDTH as BAR_WIDTH};
pub use segmented::Segmented;
pub use spin::SpinButton;
pub use textfield::TextField;
pub use toggle::Toggle;
pub use tooltip::tooltip;

use super::draw::{BLACK, Canvas, Rect};
use super::theme;
use crate::text;

/// The face of a widget, under the pointer and while pressed, and the chosen entry: the desktop theme's colours.
pub fn face() -> u32 {
    theme::palette().face
}

pub fn hover() -> u32 {
    theme::palette().face_hover
}

pub fn pressed() -> u32 {
    theme::palette().face_on
}

pub fn selected() -> u32 {
    theme::palette().title_active
}

pub const EDGE: u32 = 0x404040;
pub const FIELD: u32 = 0xFFFFFF;
pub const OFF_FACE: u32 = 0xD0D0D0;
pub const OFF_TEXT: u32 = 0x808080;
pub const OFF_EDGE: u32 = 0x909090;
/// Height of a row in lists and drop-down lists.
pub const ROW: i32 = 20;

/// What the pointer is doing, for the hover and pressed looks.
#[derive(Clone, Copy)]
pub struct Ui {
    pub pointer: (i32, i32),
    pub down: bool,
}

impl Ui {
    pub fn hover(&self, r: Rect) -> bool {
        r.contains(self.pointer.0, self.pointer.1)
    }

    pub fn pressed(&self, r: Rect) -> bool {
        self.down && self.hover(r)
    }
}

/// What a widget reports after a press or a key.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Ev {
    None,
    /// The value changed (a check box was toggled, another row was chosen, a character was typed).
    Changed,
    /// Enter or a click that means "do it" (a button).
    Activated,
}

pub trait Widget {
    fn rect(&self) -> Rect;
    fn set_rect(&mut self, r: Rect);
    fn enabled(&self) -> bool {
        true
    }
    fn draw(&self, c: &mut Canvas, ui: &Ui, focused: bool);
    /// Drawn after everything else (an open drop-down list).
    fn draw_popup(&self, _c: &mut Canvas, _ui: &Ui) {}
    /// Does a click at this point belong to the widget (an open list reaches beyond the rectangle)?
    fn hit(&self, x: i32, y: i32) -> bool {
        self.rect().contains(x, y)
    }
    /// An open popup takes every click and key until it closes.
    fn is_open(&self) -> bool {
        false
    }
    fn press(&mut self, _x: i32, _y: i32) -> Ev {
        Ev::None
    }
    fn key(&mut self, _c: char) -> Ev {
        Ev::None
    }
    /// The pointer moved with the left button held after a press (dragging a scroll bar thumb).
    fn drag(&mut self, _x: i32, _y: i32) {}
    /// The left button went up.
    fn release(&mut self) {}
    /// Wheel steps over the widget, positive towards the start: true if it scrolled.
    fn wheel(&mut self, _steps: i32) -> bool {
        false
    }
    /// Focus left the widget: close a popup, finish an entry.
    fn blur(&mut self) {}
}

/// Implements `rect` and `set_rect` of `Widget` for a struct with a `rect` field.
macro_rules! rect_access {
    () => {
        fn rect(&self) -> Rect {
            self.rect
        }

        fn set_rect(&mut self, r: Rect) {
            self.rect = r;
        }
    };
}
use rect_access;

/// Enter and Space.
pub fn is_activate(c: char) -> bool {
    matches!(c, ' ' | '\r' | '\n')
}

/// A dotted rectangle inside `r`: the keyboard focus.
pub fn focus_ring(c: &mut Canvas, r: Rect) {
    let r = Rect::new(r.x + 2, r.y + 2, r.w - 4, r.h - 4);
    if r.w < 2 || r.h < 2 {
        return;
    }
    for x in (r.x..r.x + r.w).step_by(2) {
        c.fill(Rect::new(x, r.y, 1, 1), BLACK);
        c.fill(Rect::new(x, r.y + r.h - 1, 1, 1), BLACK);
    }
    for y in (r.y..r.y + r.h).step_by(2) {
        c.fill(Rect::new(r.x, y, 1, 1), BLACK);
        c.fill(Rect::new(r.x + r.w - 1, y, 1, 1), BLACK);
    }
}

/// A field with a sunken edge (dark top and left, light bottom and right).
pub fn sunken(c: &mut Canvas, r: Rect, fill: u32) {
    c.fill(r, fill);
    c.fill(Rect::new(r.x, r.y, r.w, 1), 0x606060);
    c.fill(Rect::new(r.x, r.y, 1, r.h), 0x606060);
    c.fill(Rect::new(r.x, r.y + r.h - 1, r.w, 1), 0xFFFFFF);
    c.fill(Rect::new(r.x + r.w - 1, r.y, 1, r.h), 0xFFFFFF);
}

/// A small triangle centered at `cx`, `cy`: `down` points down, else up.
pub fn arrow(c: &mut Canvas, cx: i32, cy: i32, down: bool, color: u32) {
    for k in 0..4 {
        let (y, half) = if down { (cy - 2 + k, 3 - k) } else { (cy + 1 - k, 3 - k) };
        c.fill(Rect::new(cx - half, y, 2 * half + 1, 1), color);
    }
}

/// Text left aligned and vertically centered in `r`, cut off at the right edge.
pub fn text_in(c: &mut Canvas, r: Rect, pad: i32, s: &str, color: u32) {
    c.label(r.x + pad, r.y + (r.h - 16) / 2, s, ((r.w - 2 * pad) / 8).max(0), color);
}

/// Text centered in `r`.
pub fn centered(c: &mut Canvas, r: Rect, s: &str, color: u32) {
    let cols = (text::columns(s) as i32).min(((r.w - 4) / 8).max(0));
    c.label(r.x + (r.w - cols * 8) / 2, r.y + (r.h - 16) / 2, s, cols, color);
}

/// Can this character be typed into a text field?
pub fn printable(c: char) -> bool {
    !c.is_control() && !('\u{E000}'..='\u{F8FF}').contains(&c)
}
