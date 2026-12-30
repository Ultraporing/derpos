//! Window functions beyond creating and painting: moving.

use super::api::{Call, Function, function};
use super::controls;
use crate::gui::native::{self, near};
use crate::gui::native_children as children;
use crate::gui::native_place as place;

pub(super) const API: &[Function] = &[function("USER", 56, "MOVEWINDOW", 12, move_window)];

/// MoveWindow(window, x, y, width, height, repaint): a control inside its window, else the window with its frame.
fn move_window(call: &mut Call) -> Option<u32> {
    let [height, width, y, x] = [call.word(2)?, call.word(4)?, call.word(6)?, call.word(8)?].map(|v| v as i16 as i32);
    let handle = call.word(10)?;
    if let Some((_, control)) = controls::native_of(call, handle) {
        children::set_child_rect(control, Some((x, y)), Some((width, height)));
        native::touch();
        return Some(1);
    }
    let Some((id, _)) = call.process.win16.as_ref()?.windows.window(handle) else { return Some(0) };
    let Some((border, top)) = native::peek(id, place::frame) else { return Some(0) };
    let (width, height) = (near(width) - 2 * border, near(height) - top - border);
    if !place::resize(id, width, height) {
        return Some(0);
    }
    native::with(id, |w| {
        (w.place.x, w.place.y) = (near(x) + border, near(y) + top);
        w.place.moved = true;
    });
    Some(1)
}
