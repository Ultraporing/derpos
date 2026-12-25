//! The Task Manager (start menu, Ctrl+Shift+Esc): tab Processes lists the programs of this console with their
//! CPU share, memory, threads and state and ends one ("End task", Del, the context menu); tab Performance draws the
//! last minute of every CPU, the memory, the disks and the network. The numbers come once a second (`sample.rs`).
//!
//! Ending a program is `kill`: the same check of the session (`Right::Run`), only programs of the desktop's own
//! console, and never the kernel. It is asked for once more in a confirmation, and checked again when confirmed.

mod desk;
mod perf;
mod procs;
mod sample;

use super::draw::{BLACK, Canvas, Rect, WHITE};
use super::theme;
use super::trace;
use super::widgets::{Button, Ev, Segmented, Ui, Widget, centered};
use crate::text;
use alloc::string::String;
use alloc::vec::Vec;
use procs::Table;
use sample::Sampler;

const GAP: i32 = 8;
const FOOT: i32 = 36;
const MENU_ITEMS: [&str; 2] = ["End task", "Properties"];
const MENU_W: i32 = 120;
const MENU_ROW: i32 = 22;

pub struct TaskManager {
    tabs: Segmented,
    table: Table,
    sampler: Sampler,
    end: Button,
    /// The right-click menu: where it is, and the program it is for.
    menu: Option<(i32, i32, u32)>,
    /// The question before a program is ended: its number and name.
    confirm: Option<(u32, String)>,
    yes: Button,
    no: Button,
    /// A message for the desktop's message box (title, text).
    pub notice: Option<(String, String)>,
    /// What the trace said of the rows last, so that it speaks only of changes.
    traced: String,
}

impl TaskManager {
    pub fn new() -> TaskManager {
        trace::line("gui: taskmgr opened");
        let mut app = TaskManager {
            tabs: Segmented::new(&["Processes", "Performance"]),
            table: Table::new(),
            sampler: Sampler::default(),
            end: Button::new("End task"),
            menu: None,
            confirm: None,
            yes: Button::new("End task"),
            no: Button::new("Cancel"),
            notice: None,
            traced: String::new(),
        };
        app.tick();
        app
    }

    /// Once per frame: a new sample when a second has begun.
    pub fn tick(&mut self) {
        if !self.sampler.tick() {
            return;
        }
        self.table.set_rows(self.sampler.rows.clone());
        if trace::on() {
            let list: Vec<String> = self.sampler.rows.iter().map(|r| alloc::format!("{} {}", r.pid, r.name)).collect();
            let line = list.join("; ");
            if line != self.traced {
                trace::line(&alloc::format!("gui: taskmgr rows: {line}"));
                self.traced = line;
            }
        }
    }

    fn performance(&self) -> bool {
        self.tabs.selected == 1
    }

    fn layout(&mut self, content: Rect) -> Rect {
        self.tabs.rect = Rect::new(content.x + GAP, content.y + GAP, 260, 24);
        let foot = content.y + content.h - FOOT + 4;
        self.end.rect = Rect::new(content.x + content.w - GAP - 110, foot, 110, 26);
        self.end.enabled = self.table.selected_row().is_some_and(|r| !r.kernel);
        let body_y = content.y + GAP + 24 + GAP;
        let body = Rect::new(content.x + GAP, body_y, (content.w - 2 * GAP).max(0), (foot - GAP - body_y).max(0));
        if self.confirm.is_some() {
            let d = dialog(content);
            self.yes.rect = Rect::new(d.x + d.w / 2 - 116, d.y + d.h - 38, 110, 26);
            self.no.rect = Rect::new(d.x + d.w / 2 + 6, d.y + d.h - 38, 110, 26);
        }
        body
    }

    pub fn draw(&mut self, c: &mut Canvas, content: Rect, ui: &Ui) {
        let body = self.layout(content);
        self.tabs.draw(c, ui, false);
        let s = &self.sampler;
        let programs = self.table.rows.iter().filter(|r| !r.kernel).count();
        let status = alloc::format!(
            "{programs} program{}   CPU {}   memory {}",
            if programs == 1 { "" } else { "s" },
            sample::percent(s.total.last()),
            sample::percent(s.memory.last())
        );
        c.label(content.x + GAP, content.y + content.h - FOOT + 9, &status, (content.w - 140) / 8, BLACK);
        if self.performance() {
            perf::draw(c, body, &self.sampler);
        } else {
            self.table.draw(c, body, ui.pointer);
            self.end.draw(c, ui, false);
        }
        if let Some((x, y, _)) = self.menu {
            let m = Rect::new(x, y, MENU_W, MENU_ROW * MENU_ITEMS.len() as i32 + 4);
            c.fill(m, theme::palette().button);
            c.frame(m, 0x202020);
            for (n, item) in MENU_ITEMS.iter().enumerate() {
                let r = Rect::new(m.x + 2, m.y + 2 + n as i32 * MENU_ROW, m.w - 4, MENU_ROW);
                if ui.hover(r) {
                    c.fill(r, theme::palette().face_on);
                }
                c.label(r.x + 8, r.y + 3, item, (r.w - 16) / 8, BLACK);
            }
        }
        if let Some((pid, name)) = &self.confirm {
            let d = dialog(content);
            c.fill(Rect::new(d.x + 4, d.y + 4, d.w, d.h), 0x303030);
            c.fill(d, theme::palette().window);
            c.frame(d, 0x202020);
            c.fill(Rect::new(d.x + 2, d.y + 2, d.w - 4, 22), 0xA02020);
            c.label(d.x + 8, d.y + 5, "End task", 20, WHITE);
            let line = alloc::format!("End {name} (PID {pid})?");
            centered(c, Rect::new(d.x, d.y + 34, d.w, 18), &line, BLACK);
            centered(c, Rect::new(d.x, d.y + 54, d.w, 18), "Data it has not saved is lost.", BLACK);
            self.yes.draw(c, ui, true);
            self.no.draw(c, ui, false);
        }
    }

    /// A left click in the window's content.
    pub fn press(&mut self, content: Rect, x: i32, y: i32) {
        let body = self.layout(content);
        if self.confirm.is_some() {
            if self.yes.hit(x, y) {
                self.finish_end();
            } else if self.no.hit(x, y) {
                self.cancel();
            }
            return;
        }
        if let Some((mx, my, pid)) = self.menu.take() {
            let item = (0..MENU_ITEMS.len())
                .find(|&n| Rect::new(mx + 2, my + 2 + n as i32 * MENU_ROW, MENU_W - 4, MENU_ROW).contains(x, y));
            match item {
                Some(0) => self.ask_end(pid),
                Some(_) => self.properties(pid),
                None => {}
            }
            return;
        }
        if self.tabs.hit(x, y) {
            if self.tabs.press(x, y) == Ev::Changed {
                self.tab_changed();
            }
            return;
        }
        if self.performance() {
            return;
        }
        if self.end.hit(x, y) {
            if self.end.press(x, y) == Ev::Activated
                && let Some(pid) = self.table.selected
            {
                self.ask_end(pid);
            }
            return;
        }
        if let Some(column) = Table::header_hit(body, x, y) {
            self.table.sort_by(column);
            let order = if self.table.descending { "descending" } else { "ascending" };
            trace::line(&alloc::format!("gui: taskmgr sorted by {} {order}", procs::column_name(column)));
            return;
        }
        if self.table.press_bar(body, x, y) {
            return;
        }
        if let Some(n) = self.table.row_at(body, x, y) {
            self.select(body, n);
        }
    }

    /// A right click: on a row it selects the row and opens the menu for it.
    pub fn right_press(&mut self, content: Rect, x: i32, y: i32) {
        let body = self.layout(content);
        self.menu = None;
        if self.confirm.is_some() || self.performance() {
            return;
        }
        let Some(n) = self.table.row_at(body, x, y) else { return };
        self.select(body, n);
        if let Some(pid) = self.table.selected {
            let h = MENU_ROW * MENU_ITEMS.len() as i32 + 4;
            let mx = x.min(content.x + content.w - MENU_W);
            let my = y.min(content.y + content.h - h);
            self.menu = Some((mx, my, pid));
            trace::line("gui: taskmgr menu open: End task, Properties");
        }
    }

    pub fn drag(&mut self, content: Rect, y: i32) {
        let body = self.layout(content);
        if !self.performance() {
            self.table.drag_bar(body, y);
        }
    }

    pub fn release(&mut self) {
        self.table.bar.release();
    }

    pub fn wheel(&mut self, content: Rect, steps: i32) {
        let body = self.layout(content);
        if !self.performance() {
            self.table.wheel(body, steps);
        }
    }

    /// A key: Up, Down, Home, End, Page keys move the selection, Del ends the program, Tab changes the tab.
    pub fn key(&mut self, content: Rect, c: char) {
        let body = self.layout(content);
        if self.confirm.is_some() {
            match c {
                '\r' | '\n' => self.finish_end(),
                '\x1b' => self.cancel(),
                _ => {}
            }
            return;
        }
        if self.menu.take().is_some() && c == '\x1b' {
            return;
        }
        if c == '\t' {
            self.tabs.selected = 1 - self.tabs.selected.min(1);
            self.tab_changed();
            return;
        }
        if self.performance() {
            return;
        }
        let rows = self.table.rows.len();
        if rows == 0 {
            return;
        }
        let page = self.table.view(body).visible.max(1);
        let at = self.table.selected_index();
        let next = match c {
            text::DOWN => at.map_or(0, |n| (n + 1).min(rows - 1)),
            text::UP => at.map_or(0, |n| n.saturating_sub(1)),
            text::HOME => 0,
            text::END => rows - 1,
            text::PAGE_DOWN => at.map_or(0, |n| (n + page).min(rows - 1)),
            text::PAGE_UP => at.map_or(0, |n| n.saturating_sub(page)),
            text::DELETE => {
                if let Some(pid) = self.table.selected {
                    self.ask_end(pid);
                }
                return;
            }
            _ => return,
        };
        self.select(body, next);
    }

    fn select(&mut self, body: Rect, n: usize) {
        self.table.select_index(body, n);
        if let Some(row) = self.table.selected_row() {
            trace::line(&alloc::format!("gui: taskmgr selected {} {}", row.pid, row.name));
        }
    }

    fn tab_changed(&mut self) {
        self.menu = None;
        let name = if self.performance() { "performance" } else { "processes" };
        trace::line(&alloc::format!("gui: taskmgr tab {name}"));
    }

    /// Asks before ending program `pid`; the kernel is refused at once.
    fn ask_end(&mut self, pid: u32) {
        let Some(row) = self.table.rows.iter().find(|r| r.pid == pid) else { return };
        if row.kernel {
            self.refuse("The kernel's own threads cannot be ended.");
            return;
        }
        trace::line(&alloc::format!("gui: taskmgr confirm end {} {}", row.pid, row.name));
        self.confirm = Some((row.pid, row.name.clone()));
    }

    fn cancel(&mut self) {
        self.confirm = None;
        trace::line("gui: taskmgr end cancelled");
    }

    /// The confirmation said yes: the rights are checked again, as `kill` would.
    fn finish_end(&mut self) {
        let Some((pid, name)) = self.confirm.take() else { return };
        if crate::session::require(crate::session::Right::Run).is_err() {
            return self.refuse("Log in first.");
        }
        match crate::process::kill_job(pid) {
            Ok(()) => trace::line(&alloc::format!("gui: taskmgr ended {pid} {name}")),
            Err(e) => self.refuse(&alloc::format!("{name} (PID {pid}): {e}")),
        }
    }

    fn refuse(&mut self, why: &str) {
        trace::line(&alloc::format!("gui: taskmgr refused: {why}"));
        self.notice = Some((String::from("End task"), String::from(why)));
    }

    /// The Properties of the context menu: everything the table knows of the program, in a message box.
    fn properties(&mut self, pid: u32) {
        let Some(row) = self.table.rows.iter().find(|r| r.pid == pid) else { return };
        let text = alloc::format!(
            "{} - PID {}, owner {}, state {}, {} threads, CPU {}, memory {}.{}",
            row.name,
            row.pid,
            row.owner,
            row.state,
            row.threads,
            sample::percent(row.cpu),
            sample::bytes(row.memory),
            if row.kernel { " The kernel cannot be ended." } else { "" }
        );
        trace::line(&alloc::format!("gui: taskmgr properties {} {}", row.pid, row.name));
        self.notice = Some((String::from("Properties"), text));
    }
}

/// The confirmation box, centered in the window.
fn dialog(content: Rect) -> Rect {
    let (w, h) = (360.min(content.w), 120.min(content.h));
    Rect::new(content.x + (content.w - w) / 2, content.y + (content.h - h) / 3, w, h)
}
