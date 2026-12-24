//! The keyboard in the menus of a program window: F10 or a tap of Alt selects the menu bar, Alt and a letter opens a
//! menu, the arrows, Enter, Escape and the mnemonics move through it. Clicks and drawing are in menubar.rs.

use super::focus::LEFT_ALT;
use super::menubar::{bar_items, popup, usable};
use super::native_menu::{self, Item, Shown};
use super::window::Window;
use super::{App, Desktop, native, trace};
use crate::input::{KeyEvent, Mods, Source};
use crate::text;

const F10: u16 = 0x44;

/// The next usable item after `from` in a ring, or the first (last) one without `from`.
fn step(items: &[Item], from: Option<usize>, backwards: bool) -> Option<usize> {
    let length = items.len();
    if length == 0 {
        return None;
    }
    let start = from.filter(|&f| f < length).unwrap_or(if backwards { 0 } else { length - 1 });
    let around = |n: usize| if backwards { (start + length - n % length) % length } else { (start + n) % length };
    (1..=length).map(around).find(|&at| usable(&items[at]))
}

fn by_letter(items: &[Item], letter: char) -> Option<usize> {
    let letter = letter.to_ascii_lowercase();
    items.iter().position(|i| usable(i) && i.mnemonic == Some(letter))
}

impl Desktop<'_> {
    /// A typed character for the program window on top.
    pub(super) fn program_window_key(&mut self, id: u32, c: char) {
        if super::modal::disabled(id) {
            return;
        }
        // Alt and a letter is a mnemonic for Windows programs; DOS programs and virtual machines take it as a key
        let windows = native::peek(id, |w| w.owner != 0 && !w.raw_keys) == Some(true);
        if windows && self.alt_held && c.is_ascii_alphanumeric() {
            if !self.menu_mnemonic(c) {
                super::native_keys::sys_key_input(id, c);
            }
            return;
        }
        // Ctrl+H, I, J or M: `track` has sent the letter's key, so only the character follows (an edit takes it first)
        if windows && self.ctrl_letter && matches!(c, '\x08' | '\t' | '\n' | '\r') {
            if !super::native_children::key(id, c) {
                native::post(id, native::WM_CHAR, c as u64, 1);
            }
            return;
        }
        native::key_input(id, c);
    }

    /// The top window and its menu bar's items, if it is a program window that takes keys.
    fn top_bar(&self) -> Option<(u32, &Window)> {
        let window = self.windows.last()?;
        let App::Native(id) = window.app else { return None };
        let taken = self.start.open || self.notice.is_some() || self.login.is_some();
        (!taken && window.menu_bar().is_some() && !super::modal::disabled(id)).then_some((id, window))
    }

    /// Opens the menu of bar item `n` of the top window with its first entry selected, or sends its command.
    fn open_bar_item(&mut self, n: usize, enter: bool) {
        let Some((id, window)) = self.top_bar() else { return };
        let Some((item, at)) = bar_items(window).into_iter().nth(n) else { return };
        if !usable(&item) {
            return;
        }
        if item.sub != 0 {
            trace::line("gui: menu opened");
            native_menu::open(id, item.sub, (at.x, at.y + at.h), Some(n));
            native_menu::select(step(&native_menu::items(item.sub), None, false));
        } else if enter {
            trace::line(&alloc::format!("gui: menu command {}", item.id));
            native_menu::choose(0);
            native::post(id, native::WM_COMMAND, item.id & 0xFFFF, 0);
        }
    }

    /// F10 or a tap of Alt: the menu bar is selected, or what is open closes.
    fn toggle_menu_bar(&mut self) {
        if native_menu::shown().is_some() {
            native_menu::choose(0);
            return;
        }
        let Some((id, window)) = self.top_bar() else { return };
        let items: alloc::vec::Vec<Item> = bar_items(window).into_iter().map(|i| i.0).collect();
        if let Some(first) = step(&items, None, false) {
            trace::line("gui: menu bar selected");
            native_menu::bar(id, first);
        }
    }

    /// Alt and a letter opens the bar's menu with that mnemonic.
    pub(super) fn menu_mnemonic(&mut self, c: char) -> bool {
        let Some((id, window)) = self.top_bar() else { return false };
        let items: alloc::vec::Vec<Item> = bar_items(window).into_iter().map(|i| i.0).collect();
        let Some(n) = by_letter(&items, c) else { return false };
        native_menu::bar(id, n);
        self.open_bar_item(n, true);
        true
    }

    /// F10 and the tap of Alt, seen in the key events (they type no character).
    pub(super) fn menu_key_event(&mut self, key: &KeyEvent) {
        let set1 = crate::input::codes::set1(key);
        if key.source != Source::Serial && set1 == LEFT_ALT && !key.mods.has(Mods::CTRL) {
            if key.pressed && !key.repeat {
                self.alt_alone = true;
            } else if !key.pressed && core::mem::take(&mut self.alt_alone) && !super::focus::alt_chord() {
                self.toggle_menu_bar();
            }
        } else if key.pressed {
            self.alt_alone = false;
            if set1 == F10 && !key.repeat {
                self.toggle_menu_bar();
            }
        }
    }

    /// A key while a menu is open or the bar is selected: nothing of it reaches the program.
    pub(super) fn open_menu_key(&mut self, c: char) -> bool {
        let Some(shown) = native_menu::shown() else { return false };
        match shown.levels.len() {
            0 => self.bar_key(&shown, c),
            _ => self.popup_key(&shown, c),
        }
        native::touch();
        true
    }

    fn bar_key(&mut self, shown: &Shown, c: char) {
        let Some((id, window)) = self.top_bar().filter(|t| t.0 == shown.window) else {
            native_menu::choose(0);
            return;
        };
        let items: alloc::vec::Vec<Item> = bar_items(window).into_iter().map(|i| i.0).collect();
        let at = shown.bar.unwrap_or(0);
        match c {
            text::LEFT | text::RIGHT => {
                if let Some(n) = step(&items, Some(at), c == text::LEFT) {
                    native_menu::bar(id, n);
                }
            }
            text::UP | text::DOWN => self.open_bar_item(at, false),
            '\r' | '\n' => self.open_bar_item(at, true),
            '\x1b' => native_menu::choose(0),
            c => {
                if let Some(n) = by_letter(&items, c) {
                    native_menu::bar(id, n);
                    self.open_bar_item(n, true);
                }
            }
        }
    }

    /// Left or Right past the end of a popup: the menu of the neighbouring bar item.
    fn neighbour_menu(&mut self, shown: &Shown, backwards: bool) {
        let Some(at) = shown.bar else { return };
        let Some((_, window)) = self.top_bar().filter(|t| t.0 == shown.window) else { return };
        let items: alloc::vec::Vec<Item> = bar_items(window).into_iter().map(|i| i.0).collect();
        let Some(n) = step(&items, Some(at), backwards) else { return };
        match items[n].sub {
            0 => native_menu::bar(shown.window, n),
            _ => self.open_bar_item(n, false),
        }
    }

    /// Chooses row `n` of the deepest popup, or opens its submenu.
    fn activate(&mut self, shown: &Shown, n: usize) {
        let Some(level) = shown.levels.last() else { return };
        let screen = (self.canvas.width, self.canvas.height);
        let (frame, rows) = popup(level.menu, level.x, level.y, screen);
        let Some((item, row)) = rows.into_iter().nth(n).filter(|r| usable(&r.0)) else { return };
        native_menu::select(Some(n));
        if item.sub != 0 {
            native_menu::descend(shown.levels.len() - 1, item.sub, (frame.x + frame.w - 4, row.y - 2));
            native_menu::select(step(&native_menu::items(item.sub), None, false));
        } else {
            trace::line(&alloc::format!("gui: menu command {}", item.id));
            native_menu::choose(item.id);
        }
    }

    fn popup_key(&mut self, shown: &Shown, c: char) {
        let Some(level) = shown.levels.last() else { return };
        let items = native_menu::items(level.menu);
        let selected = level.selected;
        let deeper = shown.levels.len() > 1;
        match c {
            text::UP | text::DOWN => native_menu::select(step(&items, selected, c == text::UP)),
            text::RIGHT => match selected.filter(|&n| items.get(n).is_some_and(|i| i.sub != 0)) {
                Some(n) => self.activate(shown, n),
                None => self.neighbour_menu(shown, false),
            },
            text::LEFT if deeper => native_menu::ascend(),
            text::LEFT => self.neighbour_menu(shown, true),
            '\r' | '\n' => {
                if let Some(n) = selected {
                    self.activate(shown, n);
                }
            }
            '\x1b' if deeper => native_menu::ascend(),
            '\x1b' => match shown.bar {
                Some(n) => native_menu::bar(shown.window, n),
                None => native_menu::choose(0),
            },
            c => {
                if let Some(n) = by_letter(&items, c) {
                    self.activate(shown, n);
                }
            }
        }
    }
}
