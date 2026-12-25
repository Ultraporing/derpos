//! The Processes tab: a table of the programs and the kernel (name, number, owner, CPU, memory, threads, state),
//! sorted by a click on a column header (a second click turns the order round). The kernel's row stays at the
//! end, like the system group of other task managers. The selection follows the program, not the row.

use super::sample::{Row, bytes, percent};
use crate::gui::draw::{BLACK, Canvas, Rect, WHITE};
use crate::gui::widgets::{EDGE, ROW, Scrollbar, View, arrow, face, selected, sunken, text_in};
use alloc::string::String;
use alloc::vec::Vec;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Column {
    Name,
    Pid,
    Owner,
    Cpu,
    Memory,
    Threads,
    State,
}

/// Header text, width in pixels (0: the rest), right aligned, short name for the trace.
const COLUMNS: [(Column, &str, i32, bool, &str); 7] = [
    (Column::Name, "Name", 0, false, "name"),
    (Column::Pid, "PID", 56, true, "pid"),
    (Column::Owner, "Owner", 150, false, "owner"),
    (Column::Cpu, "CPU", 64, true, "cpu"),
    (Column::Memory, "Memory", 92, true, "memory"),
    (Column::Threads, "Threads", 70, true, "threads"),
    (Column::State, "State", 84, false, "state"),
];

pub fn column_name(c: Column) -> &'static str {
    COLUMNS.iter().find(|k| k.0 == c).map_or("", |k| k.4)
}

pub struct Table {
    pub sort: Column,
    pub descending: bool,
    /// The program chosen, by its number.
    pub selected: Option<u32>,
    pub offset: usize,
    pub bar: Scrollbar,
    /// The rows in the order shown.
    pub rows: Vec<Row>,
}

impl Table {
    pub fn new() -> Table {
        Table {
            sort: Column::Name,
            descending: false,
            selected: None,
            offset: 0,
            bar: Scrollbar::new(),
            rows: Vec::new(),
        }
    }

    /// Takes the rows of a new sample, in the chosen order (the kernel last).
    pub fn set_rows(&mut self, mut rows: Vec<Row>) {
        let key = self.sort;
        rows.sort_by(|a, b| {
            let order = match key {
                Column::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
                Column::Pid => a.pid.cmp(&b.pid),
                Column::Owner => a.owner.cmp(&b.owner),
                Column::Cpu => a.cpu.cmp(&b.cpu),
                Column::Memory => a.memory.cmp(&b.memory),
                Column::Threads => a.threads.cmp(&b.threads),
                Column::State => a.state.cmp(b.state),
            };
            let order = if self.descending { order.reverse() } else { order };
            a.kernel.cmp(&b.kernel).then(order).then(a.pid.cmp(&b.pid))
        });
        self.rows = rows;
        if self.selected.is_some_and(|pid| !self.rows.iter().any(|r| r.pid == pid)) {
            self.selected = None;
        }
    }

    /// A click on a header: sort by it, or turn the order round. Returns the new order for the trace.
    pub fn sort_by(&mut self, column: Column) {
        if self.sort == column {
            self.descending = !self.descending;
        } else {
            self.sort = column;
            // numbers start with the largest, text with A
            self.descending = matches!(column, Column::Cpu | Column::Memory | Column::Threads);
        }
        let rows = core::mem::take(&mut self.rows);
        self.set_rows(rows);
    }

    pub fn selected_row(&self) -> Option<&Row> {
        let pid = self.selected?;
        self.rows.iter().find(|r| r.pid == pid)
    }

    fn header(area: Rect) -> Rect {
        Rect::new(area.x, area.y, area.w, ROW + 2)
    }

    /// Where the rows are (under the header, left of the scroll bar).
    fn list(area: Rect) -> Rect {
        let h = Self::header(area).h;
        Rect::new(area.x, area.y + h, area.w, (area.h - h).max(0))
    }

    fn bar_rect(area: Rect) -> Rect {
        Scrollbar::at_right(Self::list(area))
    }

    pub fn view(&self, area: Rect) -> View {
        let visible = ((Self::list(area).h - 2) / ROW).max(1) as usize;
        View::new(self.rows.len(), visible, self.offset)
    }

    /// The left edge and width of every column.
    fn cells(area: Rect) -> Vec<(Column, i32, i32)> {
        let fixed: i32 = COLUMNS.iter().map(|c| c.2).sum();
        let width = area.w - super::super::widgets::BAR_WIDTH - 2;
        let name = (width - fixed).max(80);
        let mut x = area.x + 1;
        COLUMNS
            .iter()
            .map(|c| {
                let w = if c.2 == 0 { name } else { c.2 };
                let cell = (c.0, x, w);
                x += w;
                cell
            })
            .collect()
    }

    /// The header column at a point, if the point is on the header.
    pub fn header_hit(area: Rect, x: i32, y: i32) -> Option<Column> {
        if !Self::header(area).contains(x, y) {
            return None;
        }
        Self::cells(area).into_iter().find(|&(_, cx, w)| x >= cx && x < cx + w).map(|c| c.0)
    }

    /// The row at a point, if there is one.
    pub fn row_at(&self, area: Rect, x: i32, y: i32) -> Option<usize> {
        let list = Self::list(area);
        if !list.contains(x, y) || Self::bar_rect(area).contains(x, y) {
            return None;
        }
        let n = self.view(area).at() + ((y - list.y - 1) / ROW) as usize;
        (n < self.rows.len()).then_some(n)
    }

    /// A press on the scroll bar: true if it took it.
    pub fn press_bar(&mut self, area: Rect, x: i32, y: i32) -> bool {
        let view = self.view(area);
        match self.bar.press(Self::bar_rect(area), view, x, y) {
            Some(at) => {
                self.offset = at;
                true
            }
            None => false,
        }
    }

    pub fn drag_bar(&mut self, area: Rect, y: i32) {
        if let Some(at) = self.bar.drag(Self::bar_rect(area), self.view(area), y) {
            self.offset = at;
        }
    }

    pub fn wheel(&mut self, area: Rect, steps: i32) {
        self.offset = self.view(area).wheel(steps);
    }

    /// Moves the selection `by` rows (Up, Down, Page keys) or to row `to`, and keeps it in view.
    pub fn select_index(&mut self, area: Rect, n: usize) {
        let Some(row) = self.rows.get(n) else { return };
        self.selected = Some(row.pid);
        let view = self.view(area);
        if n < view.at() {
            self.offset = n;
        } else if n >= view.at() + view.visible {
            self.offset = n + 1 - view.visible;
        }
    }

    pub fn selected_index(&self) -> Option<usize> {
        let pid = self.selected?;
        self.rows.iter().position(|r| r.pid == pid)
    }

    pub fn draw(&self, c: &mut Canvas, area: Rect, pointer: (i32, i32)) {
        let header = Self::header(area);
        c.fill(header, face());
        let cells = Self::cells(area);
        for &(column, x, w) in &cells {
            let r = Rect::new(x, header.y, w, header.h);
            c.frame(r, EDGE);
            let spec = COLUMNS.iter().find(|k| k.0 == column);
            text_in(c, r, 5, spec.map_or("", |k| k.1), BLACK);
            if column == self.sort {
                arrow(c, r.x + r.w - 9, r.y + r.h / 2, self.descending, BLACK);
            }
        }
        let list = Self::list(area);
        sunken(c, list, WHITE);
        let view = self.view(area);
        for (k, row) in self.rows.iter().enumerate().skip(view.at()).take(view.visible) {
            let y = list.y + 1 + (k - view.at()) as i32 * ROW;
            let chosen = self.selected == Some(row.pid);
            let width = list.w - super::super::widgets::BAR_WIDTH - 2;
            if chosen {
                c.fill(Rect::new(list.x + 1, y, width, ROW), selected());
            }
            let color = if chosen {
                WHITE
            } else if row.kernel {
                0x505050
            } else {
                BLACK
            };
            for &(column, x, w) in &cells {
                let spec = COLUMNS.iter().find(|s| s.0 == column);
                let text = cell_text(row, column);
                let r = Rect::new(x, y, w, ROW);
                if spec.is_some_and(|s| s.3) {
                    let cols = text.chars().count() as i32;
                    c.label(r.x + r.w - 6 - cols * 8, r.y + 2, &text, (r.w - 8) / 8, color);
                } else {
                    text_in(c, r, 5, &text, color);
                }
            }
        }
        self.bar.draw(c, Self::bar_rect(area), view, pointer);
    }
}

fn cell_text(row: &Row, column: Column) -> String {
    match column {
        Column::Name => row.name.clone(),
        Column::Pid => alloc::format!("{}", row.pid),
        Column::Owner => row.owner.clone(),
        Column::Cpu => percent(row.cpu),
        Column::Memory => bytes(row.memory),
        Column::Threads => alloc::format!("{}", row.threads),
        Column::State => String::from(row.state),
    }
}
