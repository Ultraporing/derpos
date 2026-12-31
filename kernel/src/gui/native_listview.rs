//! The list view (`SysListView32`) as a report: columns with a header, rows of text, one of them chosen. Its messages
//! are in winapi/listcalls.rs. What the program puts into one window is bounded (`BUDGET`).

use super::draw::{Canvas, Rect};
use super::native::Native;
use super::native_children::{Child, LIST_ROW};
use super::native_notify::{self as notify, NM_CLICK, NM_DBLCLK, Notify};
use crate::text;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

pub const LISTVIEW: u8 = 12;
pub const COLUMNS: usize = 16;
pub const ROWS: usize = 4096;
/// Height of the header with the columns' names.
const HEADER: i32 = 18;
/// Bytes the list views of one window may hold, each row counted with a share of its own.
const BUDGET: usize = 512 * 1024;
const ROW_COST: usize = 64;
const CELL_COST: usize = 24;
const LVN_ITEMCHANGED: i32 = -101;
const LVN_COLUMNCLICK: i32 = -108;
const LVIF_STATE: u32 = 8;
/// LVIS_FOCUSED and LVIS_SELECTED
const CHOSEN: u32 = 3;
/// Two clicks on a row within this time are a double click.
const DOUBLE_MS: u64 = 500;

#[derive(Clone, Default)]
pub struct Row {
    pub cells: Vec<String>,
    pub param: u64,
}

impl Row {
    fn cost(&self) -> usize {
        ROW_COST + self.cells.iter().map(|c| c.len() + CELL_COST).sum::<usize>()
    }
}

#[derive(Clone, Default)]
pub struct Data {
    pub columns: Vec<(String, i32)>,
    pub rows: Vec<Row>,
    bytes: usize,
}

impl Data {
    /// Counts columns and rows again, after they changed all at once (a column came or went, the rows left).
    pub fn recount(&mut self) {
        let columns: usize = self.columns.iter().map(|c| column_cost(&c.0)).sum();
        self.bytes = columns + self.rows.iter().map(Row::cost).sum::<usize>();
    }
}

fn column_cost(name: &str) -> usize {
    name.len() + CELL_COST
}

/// Puts a column at `at` (at most the end): its index, or None if the window has no room for it.
pub fn insert_column(w: &mut Native, index: usize, at: usize, name: String, width: i32) -> Option<usize> {
    let room = used(w);
    let list = Arc::make_mut(&mut w.children.get_mut(index)?.common.list);
    let at = at.min(list.columns.len());
    // every row that reaches so far gets an empty cell there
    let cells = list.rows.iter().filter(|r| r.cells.len() > at).count();
    if list.columns.len() >= COLUMNS || room + column_cost(&name) + cells * CELL_COST > BUDGET {
        return None;
    }
    list.columns.insert(at, (name, width));
    for row in list.rows.iter_mut().filter(|r| r.cells.len() > at) {
        row.cells.insert(at, String::new());
        row.cells.truncate(COLUMNS);
    }
    list.recount();
    Some(at)
}

/// The state of a list view; shared so that drawing a frame copies no rows.
pub type List = Arc<Data>;

fn used(w: &Native) -> usize {
    w.children.iter().map(|c| c.common.list.bytes).sum()
}

/// Puts `row` at `at` (at most the end): its index, or None if the window has no room for it.
pub fn insert(w: &mut Native, index: usize, at: usize, row: Row) -> Option<usize> {
    let cost = row.cost();
    if used(w) + cost > BUDGET {
        return None;
    }
    let child = w.children.get_mut(index)?;
    let list = Arc::make_mut(&mut child.common.list);
    if list.rows.len() >= ROWS {
        return None;
    }
    let at = at.min(list.rows.len());
    list.rows.insert(at, row);
    list.bytes += cost;
    if child.selected.is_some_and(|s| s >= at) {
        child.selected = child.selected.map(|s| s + 1);
    }
    Some(at)
}

/// Sets the text of one cell; false if there is no such row or column, or no room.
pub fn set_cell(w: &mut Native, index: usize, row: usize, column: usize, text: String) -> bool {
    let room = used(w);
    let Some(child) = w.children.get_mut(index) else { return false };
    let list = Arc::make_mut(&mut child.common.list);
    let Some(found) = list.rows.get_mut(row).filter(|_| column < COLUMNS) else { return false };
    let before = found.cost();
    let old = found.cells.get(column).map_or(0, |c| c.len());
    let cells = (column + 1).saturating_sub(found.cells.len());
    if room - old + text.len() + cells * CELL_COST > BUDGET {
        return false;
    }
    if found.cells.len() <= column {
        found.cells.resize(column + 1, String::new());
    }
    found.cells[column] = text;
    let after = found.cost();
    list.bytes = list.bytes - before + after;
    true
}

pub fn delete(child: &mut Child, row: usize) -> bool {
    let list = Arc::make_mut(&mut child.common.list);
    if row >= list.rows.len() {
        return false;
    }
    let gone = list.rows.remove(row);
    list.bytes -= gone.cost();
    child.selected = child.selected.filter(|&s| s != row).map(|s| s - usize::from(s > row));
    child.top = child.top.min(list.rows.len().saturating_sub(1));
    true
}

pub fn clear(child: &mut Child) {
    let list = Arc::make_mut(&mut child.common.list);
    list.rows.clear();
    list.recount();
    (child.selected, child.top) = (None, 0);
}

fn header(child: &Child) -> i32 {
    if child.common.headerless { 0 } else { HEADER }
}

/// Rows that are fully visible, at least one.
pub fn visible(child: &Child) -> usize {
    ((child.rect.3 - 4 - header(child)) / LIST_ROW).max(1) as usize
}

pub fn ensure_visible(child: &mut Child, row: usize) {
    let rows = visible(child);
    child.top = child.top.clamp(row.saturating_sub(rows - 1), row);
}

fn about(child: &Child, row: usize) -> Notify {
    let param = child.common.list.rows.get(row).map_or(0, |r| r.param);
    Notify { item: row as i32, param, ..Notify::default() }
}

/// Chooses `row` and tells the program what changed.
pub fn select(w: &mut Native, index: usize, row: Option<usize>) {
    let child = &w.children[index];
    let before = child.selected;
    if before == row {
        return;
    }
    let change = |at, old_state, new_state| Notify { old_state, new_state, changed: LVIF_STATE, ..about(child, at) };
    let (old, new) = (before.map(|at| change(at, CHOSEN, 0)), row.map(|at| change(at, 0, CHOSEN)));
    w.children[index].selected = row;
    for notice in old.into_iter().chain(new) {
        notify::send(w, index, LVN_ITEMCHANGED, notice);
    }
}

fn column_at(list: &Data, x: i32) -> Option<usize> {
    let mut left = 0;
    list.columns.iter().position(|column| {
        left += column.1;
        x < left
    })
}

pub(super) fn press(w: &mut Native, index: usize, x: i32, y: i32) {
    super::native_focus::set(w, Some(index));
    let child = &w.children[index];
    let (x, y) = (x - child.rect.0 - 2, y - child.rect.1 - 2);
    let column = column_at(&child.common.list, x);
    if y < header(child) {
        if let Some(column) = column {
            let notice = Notify { item: -1, subitem: column as i32, ..Notify::default() };
            notify::send(w, index, LVN_COLUMNCLICK, notice);
        }
        return;
    }
    let row = child.top + ((y - header(child)) / LIST_ROW) as usize;
    let row = Some(row).filter(|&r| r < child.common.list.rows.len());
    select(w, index, row);
    let child = &mut w.children[index];
    let now = crate::cpu::ticks();
    let soon = now.saturating_sub(child.common.clicked.1) <= DOUBLE_MS * crate::cpu::TIMER_HZ / 1000;
    let double = row.is_some() && soon && child.common.clicked.0 == row;
    child.common.clicked = (row.filter(|_| !double), now);
    let notice = Notify {
        subitem: column.unwrap_or(0) as i32,
        point: (x + 2, y + 2),
        ..row.map_or(Notify { item: -1, ..Notify::default() }, |r| about(child, r))
    };
    notify::send(w, index, if double { NM_DBLCLK } else { NM_CLICK }, notice);
}

pub(super) fn key(w: &mut Native, index: usize, c: char) -> bool {
    let child = &w.children[index];
    let (count, page) = (child.common.list.rows.len(), visible(child));
    let at = child.selected;
    let to = match c {
        text::UP => at.map_or(0, |a| a.saturating_sub(1)),
        text::DOWN => at.map_or(0, |a| a + 1),
        text::PAGE_UP => at.map_or(0, |a| a.saturating_sub(page)),
        text::PAGE_DOWN => at.map_or(0, |a| a + page),
        text::HOME => 0,
        text::END => usize::MAX,
        _ => return false,
    };
    if count > 0 {
        let to = to.min(count - 1);
        ensure_visible(&mut w.children[index], to);
        select(w, index, Some(to));
    }
    true
}

/// The wheel scrolls the rows.
pub(super) fn wheel(child: &mut Child, down: i32) {
    let last = child.common.list.rows.len().saturating_sub(visible(child));
    child.top = (child.top as i64 + i64::from(down.clamp(-64, 64))).clamp(0, last as i64) as usize;
}

pub(super) fn draw(canvas: &mut Canvas, r: Rect, child: &Child) {
    canvas.fill(r, 0xFFFFFF);
    canvas.frame(r, 0x808080);
    let list = &child.common.list;
    let inner = r.w - 4;
    // without columns (the other views) the first text of a row takes the width
    let whole = [(String::new(), inner)];
    let columns: &[(String, i32)] = if list.columns.is_empty() { &whole } else { &list.columns };
    let head = header(child);
    if head != 0 {
        canvas.fill(Rect::new(r.x + 2, r.y + 2, inner, head), 0xD0D0D0);
    }
    let rows = ((r.h - 4 - head) / LIST_ROW).max(0) as usize;
    for n in child.top..list.rows.len().min(child.top + rows) {
        let y = r.y + 2 + head + (n - child.top) as i32 * LIST_ROW;
        if child.selected == Some(n) {
            canvas.fill(Rect::new(r.x + 2, y, inner, LIST_ROW), 0x2060C0);
        }
    }
    let mut left = 0;
    for (column, (name, width)) in columns.iter().enumerate() {
        let room = (*width).min(inner - left);
        if room <= 0 {
            break;
        }
        let x = r.x + 2 + left;
        if head != 0 {
            canvas.label(x + 4, r.y + 3, name, room - 6, 0x000000);
            canvas.fill(Rect::new(x + room - 1, r.y + 3, 1, head - 2), 0x808080);
        }
        for (n, row) in list.rows.iter().enumerate().skip(child.top).take(rows) {
            let y = r.y + 2 + head + (n - child.top) as i32 * LIST_ROW;
            let ink = if child.selected == Some(n) { 0xFFFFFF } else { 0x000000 };
            if let Some(cell) = row.cells.get(column) {
                canvas.label(x + 4, y, cell, room - 6, ink);
            }
        }
        left += room;
    }
}
