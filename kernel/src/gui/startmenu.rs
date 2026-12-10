//! The start button, the start menu with the native programs and the power menu (Shell, Restart, Shut down).
//! Mouse and keyboard (Up, Down, Enter, Right, Left, Esc) work; Esc closes the menu, never the desktop.

use super::TASKBAR;
use super::draw::{BLACK, Canvas, Rect, WHITE};
use super::trace;
use crate::i18n::{T, tr};
use crate::text;
use alloc::format;

pub const APPS: [&str; 6] = ["Task Manager", "Terminal", "New terminal", "File Explorer", "Settings", "Text editor"];
pub const POWER: [&str; 3] = ["Shell", "Restart", "Shut down"];

const WIDTH: i32 = 230;
const HEADER: i32 = 40;
const ITEM: i32 = 34;
const FOOT: i32 = 48;
const PITEM: i32 = 30;
const PANEL: i32 = HEADER + APPS.len() as i32 * ITEM + FOOT;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Action {
    Terminal,
    NewTerminal,
    Explorer,
    Settings,
    TaskManager,
    Editor,
    Shell,
    Restart,
    Shutdown,
}

const APP_ACTIONS: [Action; 6] =
    [Action::TaskManager, Action::Terminal, Action::NewTerminal, Action::Explorer, Action::Settings, Action::Editor];
const POWER_ACTIONS: [Action; 3] = [Action::Shell, Action::Restart, Action::Shutdown];

/// The text an entry shows (in the language of the settings; `APPS` and `POWER` are the English names the trace
/// reports).
fn text_of(action: Action) -> T {
    match action {
        Action::TaskManager => T::TaskManager,
        Action::Terminal => T::Terminal,
        Action::NewTerminal => T::NewTerminal,
        Action::Explorer => T::FileExplorer,
        Action::Settings => T::Settings,
        Action::Editor => T::TextEditor,
        Action::Shell => T::Shell,
        Action::Restart => T::Restart,
        Action::Shutdown => T::ShutDown,
    }
}

#[derive(Default)]
pub struct Start {
    pub open: bool,
    power: bool,     // the power menu is open
    selected: usize, // the programs, then the power button
    chosen: usize,   // the entry of the power menu
}

/// The start button on the taskbar.
pub fn button(bar_y: i32) -> Rect {
    Rect::new(3, bar_y + 3, 88, TASKBAR - 6)
}

fn panel(bar_y: i32) -> Rect {
    Rect::new(0, bar_y - PANEL, WIDTH, PANEL)
}

fn item(bar_y: i32, n: usize) -> Rect {
    let p = panel(bar_y);
    Rect::new(p.x + 2, p.y + HEADER + n as i32 * ITEM, WIDTH - 4, ITEM)
}

fn power_button(bar_y: i32) -> Rect {
    let p = panel(bar_y);
    Rect::new(p.x + 6, p.y + PANEL - FOOT + 8, 132, 32)
}

fn power_item(bar_y: i32, n: usize) -> Rect {
    let p = panel(bar_y);
    Rect::new(WIDTH, p.y + PANEL - POWER.len() as i32 * PITEM - 2 + n as i32 * PITEM, 150, PITEM)
}

fn dot(canvas: &mut Canvas, x: i32, y: i32, color: u32) {
    canvas.fill(Rect::new(x, y, 1, 1), color);
}

/// The DerpOS mark: a blue disc with a white block letter D.
fn logo(canvas: &mut Canvas, x: i32, y: i32) {
    if super::theme::is_rat() {
        return super::rat::logo(canvas, x, y);
    }
    for dy in -9i32..9 {
        for dx in -9i32..9 {
            if (2 * dx + 1) * (2 * dx + 1) + (2 * dy + 1) * (2 * dy + 1) <= 324 {
                dot(canvas, x + 9 + dx, y + 9 + dy, 0x2E7BD6);
            }
        }
    }
    let (left, top) = (x + 5, y + 4);
    canvas.fill(Rect::new(left, top, 2, 10), WHITE); // the stem
    canvas.fill(Rect::new(left, top, 5, 2), WHITE); // top and bottom bars
    canvas.fill(Rect::new(left, top + 8, 5, 2), WHITE);
    canvas.fill(Rect::new(left + 5, top + 1, 2, 2), WHITE); // the rounded back
    canvas.fill(Rect::new(left + 5, top + 7, 2, 2), WHITE);
    canvas.fill(Rect::new(left + 6, top + 3, 2, 4), WHITE);
}

/// The power symbol: a ring open at the top with a bar through the gap.
fn power_icon(canvas: &mut Canvas, x: i32, y: i32, color: u32) {
    for dy in -8i32..8 {
        for dx in -8i32..8 {
            let d = (2 * dx + 1) * (2 * dx + 1) + (2 * dy + 1) * (2 * dy + 1); // doubled coordinates: center at the pixel gap
            let ring = (170..=262).contains(&d) && !(dy < 0 && (2 * dx + 1).abs() <= 7);
            let bar = (-1..=0).contains(&dx) && (-8..=-2).contains(&dy);
            if ring || bar {
                dot(canvas, x + 8 + dx, y + 8 + dy, color);
            }
        }
    }
}

impl Start {
    pub fn open_menu(&mut self) {
        self.open = true;
        self.power = false;
        self.selected = 0;
        self.chosen = 0;
        trace::line(&format!("gui: start menu open: {}", APPS.join(", ")));
    }

    pub fn close(&mut self) {
        if self.open {
            trace::line("gui: start menu closed");
        }
        self.open = false;
        self.power = false;
    }

    pub fn toggle(&mut self) {
        if self.open { self.close() } else { self.open_menu() }
    }

    fn open_power(&mut self) {
        self.power = true;
        self.chosen = 0;
        trace::line(&format!("gui: power menu open: {}", POWER.join(", ")));
    }

    /// The pointer moved: what is under it becomes the selected entry.
    pub fn hover(&mut self, bar_y: i32, x: i32, y: i32) {
        if !self.open {
            return;
        }
        if self.power
            && let Some(n) = (0..POWER.len()).find(|&n| power_item(bar_y, n).contains(x, y))
        {
            self.chosen = n;
        } else if let Some(n) = (0..APPS.len()).find(|&n| item(bar_y, n).contains(x, y)) {
            self.selected = n;
        } else if power_button(bar_y).contains(x, y) {
            self.selected = APPS.len();
        }
    }

    /// A click while the menu is open (the start button itself is the desktop's). Closes the menu unless it
    /// hit the power button; returns what was chosen.
    pub fn press(&mut self, bar_y: i32, x: i32, y: i32) -> Option<Action> {
        if self.power
            && let Some(n) = (0..POWER.len()).find(|&n| power_item(bar_y, n).contains(x, y))
        {
            self.close();
            return Some(POWER_ACTIONS[n]);
        }
        if let Some(n) = (0..APPS.len()).find(|&n| item(bar_y, n).contains(x, y)) {
            self.close();
            return Some(APP_ACTIONS[n]);
        }
        if power_button(bar_y).contains(x, y) {
            self.selected = APPS.len();
            if self.power {
                self.power = false;
            } else {
                self.open_power();
            }
            return None;
        }
        if !panel(bar_y).contains(x, y) {
            self.close();
        }
        None
    }

    /// A key while the menu is open. Returns what was chosen; every key is used up by the open menu.
    pub fn key(&mut self, c: char) -> Option<Action> {
        let last = APPS.len(); // the power button
        match c {
            '\x1b' if self.power => self.power = false,
            '\x1b' => self.close(),
            text::MENU => self.close(),
            text::UP if self.power => self.chosen = (self.chosen + POWER.len() - 1) % POWER.len(),
            text::DOWN if self.power => self.chosen = (self.chosen + 1) % POWER.len(),
            text::UP => self.selected = (self.selected + last) % (last + 1),
            text::DOWN => self.selected = (self.selected + 1) % (last + 1),
            text::LEFT => self.power = false,
            text::RIGHT if self.selected == last && !self.power => self.open_power(),
            '\r' | '\n' if self.power => {
                let action = POWER_ACTIONS[self.chosen];
                self.close();
                return Some(action);
            }
            '\r' | '\n' if self.selected == last => self.open_power(),
            '\r' | '\n' => {
                let action = APP_ACTIONS[self.selected];
                self.close();
                return Some(action);
            }
            _ => {}
        }
        None
    }

    pub fn draw_button(&self, canvas: &mut Canvas, bar_y: i32) {
        let r = button(bar_y);
        let theme = super::theme::palette();
        canvas.button(r, "", if self.open { theme.face_on } else { theme.face });
        logo(canvas, r.x + 6, r.y + 3);
        canvas.label(r.x + 30, r.y + (r.h - 16) / 2, tr(T::Start), 7, BLACK);
    }

    pub fn draw(&self, canvas: &mut Canvas, bar_y: i32, pointer: (i32, i32), pressed: bool) {
        if !self.open {
            return;
        }
        let p = panel(bar_y);
        let theme = super::theme::palette();
        canvas.fill(p, theme.menu);
        canvas.frame(p, 0x202020);
        canvas.fill(Rect::new(p.x + 1, p.y + 1, p.w - 2, HEADER - 1), theme.menu_head);
        logo(canvas, p.x + 10, p.y + 11);
        canvas.label(p.x + 40, p.y + 12, "DerpOS", 16, WHITE);
        let shade = |on: bool, hover: bool| match (on, hover && pressed) {
            (_, true) => theme.menu_hover,
            (true, _) => theme.face_on,
            _ => theme.menu,
        };
        for n in 0..APPS.len() {
            let r = item(bar_y, n);
            let hover = r.contains(pointer.0, pointer.1);
            canvas.fill(r, shade(self.selected == n, hover));
            let icon = Rect::new(r.x + 8, r.y + 7, 20, 20);
            match APP_ACTIONS[n] {
                Action::TaskManager => {
                    // a small graph: dark box with a rising line
                    canvas.fill(icon, 0x0B1A12);
                    for (k, h) in [4, 9, 6, 13, 10, 16].iter().enumerate() {
                        canvas.fill(Rect::new(icon.x + 2 + k as i32 * 3, icon.y + 18 - h, 2, *h), 0x3DDC6F);
                    }
                }
                Action::Terminal | Action::NewTerminal => {
                    canvas.fill(icon, 0x101010);
                    canvas.label(icon.x + 2, icon.y + 2, ">_", 2, 0x40E040);
                }
                Action::Settings => {
                    // sliders: three bars with a knob each
                    for (row, knob) in [(2, 12), (9, 5), (16, 14)] {
                        canvas.fill(Rect::new(icon.x, icon.y + row + 1, 20, 2), 0x606060);
                        canvas.fill(Rect::new(icon.x + knob - 2, icon.y + row - 1, 5, 6), 0x1C3F94);
                    }
                }
                Action::Editor => {
                    // a sheet with lines of text
                    canvas.fill(Rect::new(icon.x + 3, icon.y, 14, 20), WHITE);
                    canvas.frame(Rect::new(icon.x + 3, icon.y, 14, 20), 0x404040);
                    for row in [4, 8, 12, 16] {
                        canvas.fill(Rect::new(icon.x + 6, icon.y + row, 8, 1), 0x1C3F94);
                    }
                }
                _ => {
                    canvas.fill(Rect::new(icon.x, icon.y + 4, 20, 14), 0xE8C040);
                    canvas.fill(Rect::new(icon.x, icon.y + 1, 9, 4), 0xE8C040);
                    canvas.frame(Rect::new(icon.x, icon.y + 4, 20, 14), 0x806000);
                }
            }
            canvas.label(r.x + 38, r.y + 9, tr(text_of(APP_ACTIONS[n])), 22, BLACK);
        }
        let foot = Rect::new(p.x + 1, p.y + PANEL - FOOT, p.w - 2, FOOT - 1);
        canvas.fill(foot, theme.menu_foot);
        canvas.fill(Rect::new(foot.x, foot.y, foot.w, 1), 0x808080);
        let b = power_button(bar_y);
        let hover = b.contains(pointer.0, pointer.1);
        canvas.fill(b, if self.power { theme.menu_hover } else { shade(self.selected == APPS.len(), hover) });
        power_icon(canvas, b.x + 8, b.y + 8, 0xC02020);
        canvas.label(b.x + 34, b.y + 8, tr(T::Power), 11, BLACK);
        if self.power {
            let first = power_item(bar_y, 0);
            let menu = Rect::new(first.x, first.y - 2, first.w, PITEM * POWER.len() as i32 + 4);
            canvas.fill(menu, theme.menu);
            canvas.frame(menu, 0x202020);
            for n in 0..POWER.len() {
                let r = power_item(bar_y, n);
                let hover = r.contains(pointer.0, pointer.1);
                canvas.fill(Rect::new(r.x + 2, r.y, r.w - 4, r.h), shade(self.chosen == n, hover));
                canvas.label(r.x + 14, r.y + 7, tr(text_of(POWER_ACTIONS[n])), 16, BLACK);
            }
        }
    }
}
