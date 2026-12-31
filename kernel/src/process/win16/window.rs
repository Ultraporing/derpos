//! Window functions beyond creating and painting: destroying and moving.

use super::api::{Call, Enter, Function, function};
use super::{controls, menus};
use crate::gui::native::{self, WM_DESTROY, WM_SIZE, near};
use crate::gui::native_children as children;
use crate::gui::native_place::{self as place, WM_MOVE};
use alloc::vec::Vec;

pub(super) const API: &[Function] =
    &[function("USER", 53, "DESTROYWINDOW", 2, destroy_window), function("USER", 56, "MOVEWINDOW", 12, move_window)];

/// Calls of `DestroyWindow` whose procedures may be running at once.
const DYING: usize = 16;

/// Closes the window and the modeless dialogs it owns. Their procedures hear of it (WM_DESTROY), the dialogs' first,
/// before the call returns `result`: it is made again after each procedure.
pub(super) fn destroy(call: &mut Call, handle: u16, result: u16) -> Option<u32> {
    let windows = &call.process.win16.as_ref()?.windows;
    let Some((id, _)) = windows.window(handle) else { return Some(0) };
    if native::peek(id, |_| ()).is_none() {
        return Some(result as u32);
    }
    // the window, then what it owns, then what those own: destroyed from the back
    let mut doomed: Vec<(u16, u32)> = alloc::vec![(handle, id)];
    let mut at = 0;
    while at < doomed.len() {
        let owner = doomed[at].1;
        for &dialog in &windows.modeless {
            let Some((child, _)) = windows.window(dialog) else { continue };
            if native::peek(child, |w| w.owner_window) == Some(owner) && !doomed.iter().any(|d| d.0 == dialog) {
                doomed.push((dialog, child));
            }
        }
        at += 1;
    }
    let stack = (call.ss, call.sp);
    let dying = &mut call.process.win16.as_mut()?.windows.dying;
    // procedures that never came back do not pile up
    if dying.len() >= DYING {
        dying.remove(0);
    }
    dying.push((stack, doomed.iter().map(|d| d.0).collect(), result));
    destroying(call)?
}

/// Goes on with a destroy of this call: None inside if there is none, else what the call answers for now.
pub(super) fn destroying(call: &mut Call) -> Option<Option<u32>> {
    let stack = (call.ss, call.sp);
    loop {
        let windows = &mut call.process.win16.as_mut()?.windows;
        let Some(at) = windows.dying.iter().rposition(|d| d.0 == stack) else { return Some(None) };
        let Some(handle) = windows.dying[at].1.pop() else {
            return Some(Some(windows.dying.remove(at).2 as u32));
        };
        let Some((id, procedure)) = windows.window(handle) else { continue };
        if native::peek(id, |_| ()).is_none() {
            continue;
        }
        menus::destroy_of(call, id);
        native::close(id);
        call.enter(Enter::again(procedure, (handle, WM_DESTROY as u16, 0, 0)));
        return Some(Some(0));
    }
}

fn destroy_window(call: &mut Call) -> Option<u32> {
    if let Some(result) = destroying(call)? {
        return Some(result);
    }
    let handle = call.word(0)?;
    destroy(call, handle, 1)
}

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
    let before = native::peek(id, |w| ((w.width, w.height), (w.place.x, w.place.y)))?;
    if !place::resize(id, width, height) {
        return Some(0);
    }
    let at = (near(x) + border, near(y) + top);
    native::with(id, |w| {
        (w.place.x, w.place.y) = at;
        w.place.moved = true;
    });
    let size = native::peek(id, |w| (w.width, w.height))?;
    if before.1 != at {
        native::post(id, WM_MOVE, 0, place::lparam_pair(at.0, at.1));
    }
    if before.0 != size {
        native::post(id, WM_SIZE, 0, place::lparam_pair(size.0, size.1));
    }
    Some(1)
}
