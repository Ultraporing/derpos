//! The menu bar of a program window and its popups: drawing and clicks.

use super::draw::{Canvas, Rect};
use super::native_menu::{self, Item, MF_CHECKED, MF_DISABLED, MF_GRAYED, MF_SEPARATOR};
use super::window::Window;
use super::{App, Desktop, TASKBAR, native, trace};

const ROW: i32 = 20;
const LINE: i32 = 8;
const BAR_PADDING: i32 = 8;

pub(super) fn usable(item: &Item) -> bool {
    item.flags & (MF_GRAYED | MF_DISABLED | MF_SEPARATOR) == 0
}

/// The items of the bar of a window and where they are.
pub(super) fn bar_items(window: &Window) -> alloc::vec::Vec<(Item, Rect)> {
    let Some(bar) = window.menu_bar() else { return alloc::vec::Vec::new() };
    let App::Native(id) = window.app else { return alloc::vec::Vec::new() };
    let menu = native::peek(id, |w| w.menu).unwrap_or(0);
    let mut x = bar.x;
    native_menu::items(menu)
        .into_iter()
        .map(|item| {
            let width = native::columns(item.text.chars()) * 8 + 2 * BAR_PADDING;
            let at = Rect::new(x, bar.y, width.min((bar.x + bar.w - x).max(0)), bar.h);
            x += width;
            (item, at)
        })
        .collect()
}

/// A popup at (x, y): its frame and the rows of its items, kept on the screen.
pub(super) fn popup(menu: u64, x: i32, y: i32, screen: (i32, i32)) -> (Rect, alloc::vec::Vec<(Item, Rect)>) {
    let items = native_menu::items(menu);
    let width = items.iter().map(|i| native::columns(i.text.chars()) * 8).max().unwrap_or(0).max(64) + 44;
    let height = items.iter().map(|i| if i.flags & MF_SEPARATOR != 0 { LINE } else { ROW }).sum::<i32>() + 4;
    let x = x.clamp(0, (screen.0 - width).max(0));
    let y = y.clamp(0, (screen.1 - TASKBAR - height).max(0));
    let mut top = y + 2;
    let rows = items
        .into_iter()
        .map(|item| {
            let h = if item.flags & MF_SEPARATOR != 0 { LINE } else { ROW };
            let row = Rect::new(x + 2, top, width - 4, h);
            top += h;
            (item, row)
        })
        .collect();
    (Rect::new(x, y, width, height), rows)
}

pub(super) fn draw_bar(canvas: &mut Canvas, window: &Window, pointer: (i32, i32)) {
    let Some(bar) = window.menu_bar() else { return };
    canvas.fill(bar, 0xF0F0F0);
    let selected = native_menu::shown().filter(|s| App::Native(s.window) == window.app).and_then(|s| s.bar);
    for (n, (item, at)) in bar_items(window).into_iter().enumerate() {
        let hit = selected.map_or(at.contains(pointer.0, pointer.1), |s| s == n);
        if hit && usable(&item) {
            canvas.fill(at, 0xC0D8F0);
        }
        let color = if usable(&item) { 0x000000 } else { 0x808080 };
        text(canvas, (at.x + BAR_PADDING, at.y + 2), &item, at.w - BAR_PADDING, color);
    }
}

/// An item's text with its mnemonic underlined.
fn text(canvas: &mut Canvas, at: (i32, i32), item: &Item, max: i32, color: u32) {
    canvas.label(at.0, at.1, &item.text, max, color);
    if let Some(mark) = item.mark {
        super::native_widgets::underline(canvas, at, &item.text, mark, max, color);
    }
}

pub(super) fn draw_popups(canvas: &mut Canvas, pointer: (i32, i32)) {
    let Some(shown) = native_menu::shown() else { return };
    let screen = (canvas.width, canvas.height);
    for level in shown.levels {
        let (frame, rows) = popup(level.menu, level.x, level.y, screen);
        canvas.fill(frame, 0xF0F0F0);
        canvas.frame(frame, 0x606060);
        for (n, (item, row)) in rows.into_iter().enumerate() {
            if item.flags & MF_SEPARATOR != 0 {
                canvas.fill(Rect::new(row.x + 4, row.y + LINE / 2, row.w - 8, 1), 0x909090);
                continue;
            }
            if usable(&item) && level.selected.map_or(row.contains(pointer.0, pointer.1), |s| s == n) {
                canvas.fill(row, 0xC0D8F0);
            }
            let color = if usable(&item) { 0x000000 } else { 0x808080 };
            if item.flags & MF_CHECKED != 0 {
                canvas.fill(Rect::new(row.x + 6, row.y + 7, 6, 6), color);
            }
            text(canvas, (row.x + 20, row.y + 2), &item, row.w - 32, color);
            if item.sub != 0 {
                canvas.label(row.x + row.w - 10, row.y + 2, ">", 8, color);
            }
        }
    }
}

impl Desktop<'_> {
    /// A click while a menu is open, or on a menu bar; true if the menus took it.
    pub(super) fn menu_press(&mut self) -> bool {
        let (x, y) = (self.x, self.y);
        let screen = (self.canvas.width, self.canvas.height);
        if let Some(shown) = native_menu::shown() {
            for (level, open) in shown.levels.iter().enumerate().rev() {
                let (frame, rows) = popup(open.menu, open.x, open.y, screen);
                if !frame.contains(x, y) {
                    continue;
                }
                if let Some((item, row)) = rows.into_iter().find(|r| r.1.contains(x, y))
                    && usable(&item)
                {
                    if item.sub != 0 {
                        native_menu::descend(level, item.sub, (frame.x + frame.w - 4, row.y - 2));
                    } else {
                        trace::line(&alloc::format!("gui: menu command {}", item.id));
                        native_menu::choose(item.id);
                    }
                }
                return true;
            }
            native_menu::choose(0);
            // on the bar of the same window the click goes on to open another popup
            let bar = self.windows.iter().find(|w| w.app == App::Native(shown.window)).and_then(Window::menu_bar);
            if !bar.is_some_and(|b| b.contains(x, y)) {
                return true;
            }
        }
        if self.start.open {
            return false;
        }
        let Some(i) = self.window_at(x, y) else { return false };
        let off = matches!(self.windows[i].app, App::Native(id) if super::modal::disabled(id));
        if off || !self.windows[i].menu_bar().is_some_and(|b| b.contains(x, y)) {
            return false;
        }
        let window = self.windows.remove(i);
        let App::Native(id) = window.app else { return false };
        let hit = bar_items(&window).into_iter().enumerate().find(|b| b.1.1.contains(x, y));
        self.windows.push(window);
        if let Some((n, (item, at))) = hit
            && usable(&item)
        {
            if item.sub != 0 {
                trace::line("gui: menu opened");
                native_menu::open(id, item.sub, (at.x, at.y + at.h), Some(n));
            } else {
                native::post(id, native::WM_COMMAND, item.id & 0xFFFF, 0);
            }
        }
        true
    }

    /// An open menu closes when its window is gone, minimised or disabled, or another window came to the top.
    pub(super) fn drop_stale_menu(&mut self) {
        let Some(shown) = native_menu::shown() else {
            self.menu_top = None;
            return;
        };
        let top = self.windows.last().map(|w| w.app);
        // the window on top when this menu was first seen
        let since = self.menu_top.filter(|m| m.0 == shown.window).map_or(top, |m| m.1);
        self.menu_top = Some((shown.window, since));
        let there = self.windows.iter().any(|w| w.app == App::Native(shown.window));
        if !there || since != top || super::modal::disabled(shown.window) {
            native_menu::choose(0);
            self.menu_top = None;
        }
    }
}
