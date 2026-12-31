//! The combo box (drop-down list), the progress bar and the status bar: their state, what the mouse and the keys do
//! with them. The program's messages are in winapi/commoncontrols.rs, the drawing in native_common_draw.rs.

use super::native::{Native, with};
use super::native_children::{Child, LIST_ROW, note};
use super::native_listview::List;
use super::native_scroll::Bar;
use crate::text;
use alloc::string::String;
use alloc::vec::Vec;

pub const COMBO: u8 = 7;
pub const PROGRESS: u8 = 8;
pub const STATUS: u8 = 9;
/// Height of the closed field of a combo box and of a status bar.
pub const FIELD: i32 = 22;
pub const STATUS_HEIGHT: i32 = 20;
const COMBO_ITEMS: usize = 256;
/// Parts of a status bar, as many as fit a small window.
pub const PARTS: usize = 16;
/// Rows of a drop-down list whose program gave no room for one.
const DEFAULT_ROWS: usize = 8;

const CBN_SELCHANGE: u64 = 1;
const CBN_EDITCHANGE: u64 = 5;
/// Units of text in the field of an editable combo box.
const EDIT_LIMIT: usize = 1024;
const CBN_DROPDOWN: u64 = 7;
const CBN_CLOSEUP: u64 = 8;

/// What these controls keep besides what every control has.
#[derive(Clone, Default)]
pub struct Common {
    pub dropped: bool,
    pub position: i32,
    pub low: i32,
    pub high: i32,
    pub step: i32,
    /// The right edges of a status bar's parts, -1 for the rest of the width. Their texts are the control's items.
    pub parts: Vec<i32>,
    /// Without `WS_VISIBLE`, or hidden with `ShowWindow`.
    pub hidden: bool,
    /// `BS_NOTIFY`: a button tells about the focus.
    pub notify: bool,
    /// A combo box whose field can be typed into (its text is the control's).
    pub editable: bool,
    /// The characters the user may type there (`CB_LIMITTEXT`), 0 for as many as fit.
    pub limit: usize,
    /// A scroll bar control: its direction and state.
    pub vertical: bool,
    pub bar: Bar,
    /// The number the program keeps with each tab; the captions are the control's items.
    pub params: Vec<u64>,
    /// The tab the user picked whose `TCN_SELCHANGE` the program has not taken yet.
    pub pending: Option<usize>,
    /// A list view: columns and rows, whether it has no header, and the last click (row, time).
    pub list: List,
    pub headerless: bool,
    pub clicked: (Option<usize>, u64),
}

impl Common {
    /// The state of a new control: a progress bar from 0 to 100, a status bar of one part.
    pub fn new() -> Common {
        Common { high: 100, step: 10, parts: alloc::vec![-1], ..Common::default() }
    }
}

/// Where the list of an open combo box lies in the window's client area (x, y, width, height), and its rows. Below the
/// field, or above it if only there is room.
pub fn drop_list(client_height: i32, child: &Child) -> ((i32, i32, i32, i32), usize) {
    let (x, y, width, height) = child.rect;
    let field = height.min(FIELD);
    let room = ((height - field - 4) / LIST_ROW).max(0) as usize;
    let rows = if room == 0 { DEFAULT_ROWS } else { room };
    let rows = rows.min(child.items.len()).max(1);
    let tall = rows as i32 * LIST_ROW + 4;
    let above = y + field + tall > client_height && y >= tall;
    ((x, if above { y - tall } else { y + field }, width, tall), rows)
}

/// The combo box whose list is open: only the one with the focus can be.
fn dropped(w: &Native) -> Option<usize> {
    w.focus.filter(|&i| w.children.get(i).is_some_and(|c| c.kind == COMBO && c.common.dropped && c.enabled))
}

fn tell(w: &mut Native, index: usize, code: u64) {
    let (control, handle) = (w.children[index].control, w.children[index].handle);
    note(w, code, control, handle);
}

/// Opens or closes the list and tells the program.
pub(super) fn set_dropped(w: &mut Native, index: usize, open: bool) {
    let child = &mut w.children[index];
    if child.kind != COMBO {
        return;
    }
    if core::mem::replace(&mut child.common.dropped, open) == open {
        return;
    }
    if open {
        let rows = drop_list(w.height, child).1;
        let at = child.selected.unwrap_or(0);
        child.top = child.top.clamp(at.saturating_sub(rows - 1), at);
    }
    tell(w, index, if open { CBN_DROPDOWN } else { CBN_CLOSEUP });
}

/// Closes an open list; before the focus goes elsewhere.
pub fn close(w: &mut Native) {
    if let Some(index) = dropped(w) {
        set_dropped(w, index, false);
    }
}

/// CB_SHOWDROPDOWN: the list opens with the focus, unless the control is disabled, and closes.
pub fn show_dropdown(handle: u64, open: bool) {
    let (id, index) = super::native_children::split(handle);
    with(id, |w| {
        if !w.children.get(index).is_some_and(|c| c.kind == COMBO && c.enabled && !c.common.hidden) {
            return;
        }
        if open {
            super::native_focus::set(w, Some(index));
        }
        set_dropped(w, index, open);
    });
}

/// The left button on a combo box: its list opens; in the field of an editable one it only gets the focus.
pub fn press(w: &mut Native, index: usize, x: i32) {
    super::native_focus::set(w, Some(index));
    let child = &w.children[index];
    if !child.common.editable || x >= child.rect.0 + child.rect.2 - FIELD {
        set_dropped(w, index, true);
    }
}

/// A press while a list is open: a row chooses it, anywhere else closes the list. True if the press is used up (in the
/// list or on the combo box itself).
pub fn press_dropped(w: &mut Native, x: i32, y: i32) -> bool {
    let Some(index) = dropped(w) else { return false };
    let child = &w.children[index];
    let ((left, top, width, height), _) = drop_list(w.height, child);
    let in_list = x >= left && y >= top && x < left + width && y < top + height;
    let (cx, cy, cw, ch) = child.rect;
    let on_field = x >= cx && y >= cy && x < cx + cw && y < cy + ch.min(FIELD);
    if in_list {
        // the border around the rows chooses nothing
        let (_, rows) = drop_list(w.height, child);
        let at = y - top - 2;
        let row = child.top + (at / LIST_ROW).max(0) as usize;
        if at >= 0 && ((at / LIST_ROW) as usize) < rows && row < child.items.len() {
            choose(w, index, row);
        }
    }
    set_dropped(w, index, false);
    // a press into an editable field goes on: it places the focus there
    in_list || (on_field && !(w.children[index].common.editable && x < cx + cw - FIELD))
}

fn choose(w: &mut Native, index: usize, row: usize) {
    let child = &mut w.children[index];
    if child.common.editable {
        child.text = child.items[row].clone();
    }
    if child.selected.replace(row) != Some(row) {
        tell(w, index, CBN_SELCHANGE);
    }
}

/// A key for the combo box with the focus; false if it goes on to the window or the dialog.
pub(super) fn key(w: &mut Native, index: usize, c: char) -> bool {
    let child = &mut w.children[index];
    let open = child.common.dropped;
    let rows = drop_list(w.height, child).1;
    let (count, selected) = (child.items.len(), child.selected);
    let to = match c {
        text::UP => Some(selected.map_or(0, |at| at.saturating_sub(1))),
        text::DOWN => Some(selected.map_or(0, |at| at + 1)),
        _ => None,
    };
    if let Some(to) = to {
        if to < count {
            child.top = child.top.clamp(to.saturating_sub(rows - 1), to);
            choose(w, index, to);
        }
        return true;
    }
    let typed = !c.is_control() && !('\u{E000}'..='\u{F8FF}').contains(&c);
    if child.common.editable && (typed || c == '\x08') {
        let limit = match child.common.limit {
            0 => EDIT_LIMIT,
            n => n.min(EDIT_LIMIT),
        };
        let changed = match c {
            '\x08' => child.text.pop().is_some(),
            _ if child.text.chars().count() < limit => {
                child.text.push(c);
                true
            }
            _ => false,
        };
        if changed {
            child.selected = None;
            tell(w, index, CBN_EDITCHANGE);
        }
        return true;
    }
    match c {
        ' ' => set_dropped(w, index, !open),
        '\r' | '\n' | '\x1b' if open => set_dropped(w, index, false),
        '\t' => {
            set_dropped(w, index, false);
            return false;
        }
        _ => return false,
    }
    true
}

/// The wheel over an open list scrolls it; false if the pointer is not on one.
pub fn wheel(w: &mut Native, x: i32, y: i32, down: i32) -> bool {
    let Some(index) = dropped(w) else { return false };
    let ((left, top, width, height), rows) = drop_list(w.height, &w.children[index]);
    if x < left || y < top || x >= left + width || y >= top + height {
        return false;
    }
    let child = &mut w.children[index];
    let last = child.items.len().saturating_sub(rows);
    child.top = (child.top as i64 + i64::from(down.clamp(-64, 64))).clamp(0, last as i64) as usize;
    true
}

/// Runs `act` on the control if the handle names one.
pub fn control<R>(handle: u64, act: impl FnOnce(&mut Child) -> R) -> Option<R> {
    let (id, index) = super::native_children::split(handle);
    with(id, |w| w.children.get_mut(index).map(act)).flatten()
}

/// CB_INSERTSTRING and, at the end, CB_ADDSTRING: the index, or CB_ERRSPACE.
pub fn combo_insert(handle: u64, at: usize, text: String) -> u64 {
    control(handle, |child| {
        if child.items.len() >= COMBO_ITEMS {
            return u64::MAX - 1;
        }
        let at = at.min(child.items.len());
        child.items.insert(at, text);
        if child.selected.is_some_and(|s| s >= at) {
            child.selected = child.selected.map(|s| s + 1);
        }
        at as u64
    })
    .unwrap_or(u64::MAX)
}

/// The text of part `part` of a status bar.
pub fn set_part_text(handle: u64, part: usize, text: String) -> bool {
    control(handle, |child| {
        if part >= PARTS {
            return false;
        }
        if child.items.len() <= part {
            child.items.resize(part + 1, String::new());
        }
        child.items[part] = text;
        true
    })
    .unwrap_or(false)
}

/// Moves a progress bar within its range; the position from before.
pub fn set_position(handle: u64, to: impl FnOnce(&Common) -> i64) -> u64 {
    control(handle, |child| {
        let common = &mut child.common;
        let before = common.position;
        common.position = to(common).clamp(common.low.into(), common.high.max(common.low).into()) as i32;
        before as u32 as u64
    })
    .unwrap_or(0)
}
