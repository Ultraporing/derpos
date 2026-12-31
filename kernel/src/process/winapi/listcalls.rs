//! The messages of the list view (gui/native_listview.rs); `LVCOLUMNW` and `LVITEMW` in the program's layout.

use super::*;
use crate::gui::native::{self, Native};
use crate::gui::native_common as common;
use crate::gui::native_listview::{self as listview, COLUMNS, ROWS, Row};
use alloc::sync::Arc;

const FAILED: u64 = u64::MAX;
const LVIF_TEXT: u32 = 1;
const LVIF_PARAM: u32 = 4;
const LVIF_STATE: u32 = 8;
const LVIS_SELECTED: u32 = 2;
const LVIS_FOCUSED: u32 = 1;
const LVCF_WIDTH: u32 = 2;
const LVCF_TEXT: u32 = 4;
/// Units of one cell's text.
const CELL: u64 = 260;
const WIDEST: i32 = 4096;

/// The offsets in an `LVITEMW` that depend on the pointers' width, and its size.
struct Item {
    text: u64,
    room: u64,
    param: u64,
    size: u64,
}

fn item_layout(p: &Process) -> Item {
    match p.win32 {
        Some(_) => Item { text: 20, room: 24, param: 32, size: 36 },
        None => Item { text: 24, room: 32, param: 40, size: 48 },
    }
}

/// Runs `act` with the window and the place of the control.
fn at_control<R>(handle: u64, act: impl FnOnce(&mut Native, usize) -> R) -> Option<R> {
    let at = handle.wrapping_sub(native::CHILD_BASE);
    native::with((at / 256) as u32, |w| ((at % 256) < w.children.len() as u64).then(|| act(w, (at % 256) as usize)))
        .flatten()
}

fn text_at(p: &mut Process, address: u64) -> String {
    let pointer = p.field_pointer(address);
    if pointer == 0 || pointer == u64::MAX { String::new() } else { p.wide(pointer, CELL).unwrap_or_default() }
}

/// `LVM_INSERTCOLUMNW`
fn insert_column(p: &mut Process, handle: u64, at: u64, column: u64) -> u64 {
    let (text_offset, size) = if p.win32.is_some() { (12, 24) } else { (16, 32) };
    if !p.accessible(column, size, false) {
        return FAILED;
    }
    let mask = p.peek32(column);
    let width = if mask & LVCF_WIDTH != 0 { (p.peek32(column + 8) as i32).clamp(0, WIDEST) } else { 100 };
    let name = if mask & LVCF_TEXT != 0 { text_at(p, column + text_offset) } else { String::new() };
    common::control(handle, |child| {
        let list = Arc::make_mut(&mut child.common.list);
        if list.columns.len() >= COLUMNS {
            return FAILED;
        }
        let at = (at as u32 as usize).min(list.columns.len());
        list.columns.insert(at, (name, width));
        // cells already there move with their columns
        for row in list.rows.iter_mut().filter(|r| r.cells.len() > at) {
            row.cells.insert(at, String::new());
            row.cells.truncate(COLUMNS);
        }
        list.recount();
        at as u64
    })
    .unwrap_or(FAILED)
}

/// The fields of an `LVITEMW` the program passes in: mask, item, column.
fn head(p: &mut Process, item: u64, size: u64, write: bool) -> Option<(u32, usize, usize)> {
    p.accessible(item, size, write).then(|| (p.peek32(item), p.peek32(item + 4) as usize, p.peek32(item + 8) as usize))
}

/// `LVM_INSERTITEMW`: the new row's index.
fn insert_item(p: &mut Process, handle: u64, item: u64) -> u64 {
    let layout = item_layout(p);
    let Some((mask, at, column)) = head(p, item, layout.size, false) else { return FAILED };
    if column != 0 {
        return FAILED;
    }
    let text = if mask & LVIF_TEXT != 0 { text_at(p, item + layout.text) } else { String::new() };
    let param = if mask & LVIF_PARAM != 0 { number_at(p, item + layout.param) } else { 0 };
    let row = Row { cells: alloc::vec![text], param };
    at_control(handle, |w, index| listview::insert(w, index, at, row)).flatten().map_or(FAILED, |at| at as u64)
}

/// A number as wide as a pointer.
fn number_at(p: &mut Process, address: u64) -> u64 {
    match p.win32 {
        Some(_) => u64::from(p.peek32(address)),
        None => p.peek64(address),
    }
}

/// `LVM_SETITEMW` and `LVM_SETITEMTEXTW` (which looks at the text alone).
fn set_item(p: &mut Process, handle: u64, item: u64, text_only: Option<usize>) -> u64 {
    let layout = item_layout(p);
    let Some((mask, at, column)) = head(p, item, layout.size, false) else { return 0 };
    let at = text_only.unwrap_or(at);
    let mask = if text_only.is_some() { LVIF_TEXT } else { mask };
    let text = (mask & LVIF_TEXT != 0).then(|| text_at(p, item + layout.text));
    let param = (mask & LVIF_PARAM != 0).then(|| number_at(p, item + layout.param));
    let state = (mask & LVIF_STATE != 0).then(|| (p.peek32(item + 12), p.peek32(item + 16)));
    at_control(handle, |w, index| {
        if at >= w.children[index].common.list.rows.len() {
            return 0;
        }
        if let Some(param) = param {
            Arc::make_mut(&mut w.children[index].common.list).rows[at].param = param;
        }
        if let Some((state, mask)) = state {
            choose(w, index, Some(at), state, mask);
        }
        text.is_none_or(|text| listview::set_cell(w, index, at, column, text)) as u64
    })
    .unwrap_or(0)
}

/// Selects or unselects row `at` (all rows with None) as `state` under `mask` says.
fn choose(w: &mut Native, index: usize, at: Option<usize>, state: u32, mask: u32) {
    if mask & LVIS_SELECTED == 0 {
        return;
    }
    let selected = w.children[index].selected;
    if state & LVIS_SELECTED != 0 {
        // one row at a time: "all of them" chooses none
        if at.is_some() {
            listview::select(w, index, at);
        }
    } else if at.is_none() || at == selected {
        listview::select(w, index, None);
    }
}

/// `LVM_SETITEMSTATE`: -1 means every row.
fn set_state(p: &mut Process, handle: u64, at: u64, item: u64) -> u64 {
    let layout = item_layout(p);
    if !p.accessible(item, layout.size, false) {
        return 0;
    }
    let (state, mask) = (p.peek32(item + 12), p.peek32(item + 16));
    let at = (at as u32 != u32::MAX).then_some(at as u32 as usize);
    at_control(handle, |w, index| {
        if at.is_some_and(|at| at >= w.children[index].common.list.rows.len()) {
            return 0;
        }
        choose(w, index, at, state, mask);
        1
    })
    .unwrap_or(0)
}

fn cell(handle: u64, row: usize, column: usize) -> Option<(String, u64, bool)> {
    common::control(handle, |child| {
        let found = child.common.list.rows.get(row)?;
        let text = found.cells.get(column).cloned().unwrap_or_default();
        Some((text, found.param, child.selected == Some(row)))
    })
    .flatten()
}

/// `LVM_GETITEMW`
fn get_item(p: &mut Process, handle: u64, item: u64) -> u64 {
    let layout = item_layout(p);
    let Some((mask, at, column)) = head(p, item, layout.size, true) else { return 0 };
    let Some((text, param, selected)) = cell(handle, at, column) else { return 0 };
    if mask & LVIF_TEXT != 0 {
        let (address, room) = (p.field_pointer(item + layout.text), p.peek32(item + layout.room));
        p.put_cut(address, room.into(), &text);
    }
    if mask & LVIF_PARAM != 0 {
        match p.win32 {
            Some(_) => p.store_dword(item + layout.param, param as u32),
            None => p.store_qword(item + layout.param, param),
        }
    }
    if mask & LVIF_STATE != 0 {
        let wanted = p.peek32(item + 16);
        let state = if selected { LVIS_SELECTED | LVIS_FOCUSED } else { 0 };
        p.store_dword(item + 12, state & wanted);
    }
    1
}

/// `LVM_GETITEMTEXTW`: the units written.
fn get_text(p: &mut Process, handle: u64, at: u64, item: u64) -> u64 {
    let layout = item_layout(p);
    let Some((_, _, column)) = head(p, item, layout.size, false) else { return 0 };
    let text = cell(handle, at as u32 as usize, column).map(|c| c.0).unwrap_or_default();
    let (address, room) = (p.field_pointer(item + layout.text), p.peek32(item + layout.room));
    p.put_cut(address, room.into(), &text)
}

pub(super) fn message(p: &mut Process, handle: u64, message: u32, wparam: u64, lparam: u64) -> u64 {
    let at = wparam as u32 as usize;
    match message {
        0x1061 => insert_column(p, handle, wparam, lparam),
        0x104D => insert_item(p, handle, lparam),
        0x104C => set_item(p, handle, lparam, None),
        0x1074 => set_item(p, handle, lparam, Some(at)),
        0x104B => get_item(p, handle, lparam),
        0x1073 => get_text(p, handle, wparam, lparam),
        0x102B => set_state(p, handle, wparam, lparam),
        _ => common::control(handle, |child| {
            let rows = child.common.list.rows.len();
            let columns = child.common.list.columns.len();
            match message {
                // LVM_GETITEMCOUNT, LVM_GETSELECTEDCOUNT
                0x1004 => rows as u64,
                0x1032 => child.selected.is_some() as u64,
                // LVM_GETNEXTITEM(start, flags): the selected one, or simply the next
                0x100C => {
                    let first = if wparam as u32 == u32::MAX { 0 } else { at.saturating_add(1) };
                    let found = match lparam as u32 & LVIS_SELECTED != 0 {
                        true => child.selected.filter(|&s| s >= first),
                        false => (first < rows.min(ROWS)).then_some(first),
                    };
                    found.map_or(FAILED, |row| row as u64)
                }
                // LVM_GETITEMSTATE(item, mask)
                0x102C => {
                    let state = if child.selected == Some(at) { LVIS_SELECTED | LVIS_FOCUSED } else { 0 };
                    u64::from(state & lparam as u32)
                }
                // LVM_DELETEITEM, LVM_DELETEALLITEMS
                0x1008 => listview::delete(child, at) as u64,
                0x1009 => {
                    listview::clear(child);
                    1
                }
                // LVM_DELETECOLUMN
                0x101C if at < columns => {
                    let list = Arc::make_mut(&mut child.common.list);
                    list.columns.remove(at);
                    for row in list.rows.iter_mut().filter(|r| r.cells.len() > at) {
                        row.cells.remove(at);
                    }
                    list.recount();
                    1
                }
                // LVM_GETCOLUMNWIDTH, LVM_SETCOLUMNWIDTH (negative: fit)
                0x101D => child.common.list.columns.get(at).map_or(0, |c| c.1 as u64),
                0x101E if at < columns => {
                    let width = i32::from(lparam as u16 as i16);
                    let width = if width < 0 { 100 } else { width.min(WIDEST) };
                    Arc::make_mut(&mut child.common.list).columns[at].1 = width;
                    1
                }
                // LVM_ENSUREVISIBLE
                0x1013 if at < rows => {
                    listview::ensure_visible(child, at);
                    1
                }
                _ => 0,
            }
        })
        .unwrap_or(0),
    }
}
