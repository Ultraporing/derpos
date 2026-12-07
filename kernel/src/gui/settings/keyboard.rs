//! Keyboard: two lists as in the Ubuntu installer (languages on the left, the layouts of one language on the
//! right), a field to try the keyboard, the layouts the shortcut switches between (with their order) and the
//! shortcut. Every change goes through `settings::update` and is applied and saved at once; choosing a layout in
//! the right list makes it the active one, so that the test field shows it.

use super::super::draw::{BLACK, Canvas, Rect};
use super::super::trace;
use super::super::widgets::{Button, Ev, Item, ListBox, RadioGroup, TextField, Ui, Widget};
use super::{Env, Page};
use crate::keymap::{self, Shortcut};
use crate::settings::{self, Settings};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

const SHORTCUTS: [(&str, Shortcut); 4] = [
    ("Alt+Shift", Shortcut::AltShift),
    ("Super+Space", Shortcut::SuperSpace),
    ("Alt+Shift or Super+Space", Shortcut::Both),
    ("None", Shortcut::None),
];
const LIST_ROWS: i32 = 8;

pub struct Keyboard {
    area: Rect,
    /// The language names and the layouts of each (indexes into `keymap::layouts()`).
    groups: Vec<(String, Vec<usize>)>,
    languages: ListBox,
    variants: ListBox,
    test: TextField,
    enabled: ListBox,
    add: Button,
    remove: Button,
    up: Button,
    down: Button,
    shortcut: RadioGroup,
    /// The enabled layouts in switching order (the rows of the list).
    order: Vec<usize>,
    reported: String,
}

/// The language of a layout: the name before the bracket ("English (US)" is English).
fn language_of(name: &str) -> &str {
    name.split(" (").next().unwrap_or(name)
}

impl Keyboard {
    pub fn new() -> Keyboard {
        let mut groups: Vec<(String, Vec<usize>)> = Vec::new();
        for (n, layout) in keymap::layouts().iter().enumerate() {
            let language = language_of(layout.name);
            match groups.iter_mut().find(|g| g.0 == language) {
                Some(group) => group.1.push(n),
                None => groups.push((String::from(language), alloc::vec![n])),
            }
        }
        let mut languages = ListBox::new();
        languages.items = groups.iter().map(|g| Item::new(&g.0)).collect();
        let mut page = Keyboard {
            area: Rect::new(0, 0, 0, 0),
            groups,
            languages,
            variants: ListBox::new(),
            test: TextField::new("Type here to test your keyboard"),
            enabled: ListBox::new(),
            add: Button::new("Add"),
            remove: Button::new("Remove"),
            up: Button::new("Up"),
            down: Button::new("Down"),
            shortcut: RadioGroup::new(&SHORTCUTS.map(|s| s.0)),
            order: Vec::new(),
            reported: String::new(),
        };
        page.sync();
        page
    }

    fn group_of(&self, layout: usize) -> usize {
        self.groups.iter().position(|g| g.1.contains(&layout)).unwrap_or(0)
    }

    /// Fills the right list with the layouts of the chosen language.
    fn fill_variants(&mut self, group: usize, select: Option<usize>) {
        let layouts = keymap::layouts();
        let members = self.groups.get(group).map(|g| g.1.clone()).unwrap_or_default();
        let items = members
            .iter()
            .filter_map(|&n| layouts.get(n))
            .map(|l| {
                let mut item = Item::with_extra(l.name, l.short);
                item.enabled = keymap::drawable(l);
                item
            })
            .collect();
        self.variants.items = items;
        self.variants.selected = select.and_then(|n| members.iter().position(|&m| m == n));
        self.variants.top = 0;
    }

    fn fill_enabled(&mut self) {
        let layouts = keymap::layouts();
        let current = keymap::current();
        let items = self
            .order
            .iter()
            .filter_map(|&n| layouts.get(n).map(|l| (n, l)))
            .map(|(n, l)| Item::with_extra(l.name, if n == current { "active" } else { "" }))
            .collect();
        let chosen = self.enabled.selected;
        self.enabled.items = items;
        self.enabled.selected = chosen.filter(|&n| n < self.enabled.items.len());
    }

    fn selected_variant(&self) -> Option<usize> {
        let group = self.groups.get(self.languages.selected?)?;
        group.1.get(self.variants.selected?).copied()
    }

    fn chosen_enabled(&self) -> Option<usize> {
        self.enabled.selected.and_then(|r| self.order.get(r)).copied()
    }

    fn buttons(&mut self) {
        let row = self.enabled.selected;
        self.add.enabled = self.selected_variant().is_some_and(|n| !self.order.contains(&n));
        self.remove.enabled = self.chosen_enabled().is_some_and(|n| n != keymap::current()) && self.order.len() > 1;
        self.up.enabled = row.is_some_and(|r| r > 0);
        self.down.enabled = row.is_some_and(|r| r + 1 < self.order.len());
    }

    /// Stores a new list of enabled layouts in switching order.
    fn store_order(&mut self, order: Vec<usize>) {
        let mask = order.iter().fold(0u32, |m, &n| m | 1 << n);
        settings::update(|s| {
            s.layouts = mask;
            s.layout_order = order;
        });
        let codes: Vec<&str> = self.order_codes();
        trace::line(&format!("gui: settings layouts: {}", codes.join(",")));
    }

    fn order_codes(&self) -> Vec<&'static str> {
        let layouts = keymap::layouts();
        keymap::order().iter().filter_map(|&n| layouts.get(n)).map(|l| l.code).collect()
    }
}

impl Page for Keyboard {
    fn layout(&mut self, area: Rect) {
        self.area = area;
        let lw = (area.w - 10) * 2 / 5;
        let top = area.y + 20;
        self.languages.rect = Rect::new(area.x, top, lw, LIST_ROWS * 20 + 2);
        self.variants.rect = Rect::new(area.x + lw + 10, top, area.w - lw - 10, LIST_ROWS * 20 + 2);
        let test = top + LIST_ROWS * 20 + 10;
        self.test.rect = Rect::new(area.x, test, area.w, 24);
        let low = test + 24 + 26;
        // the right column needs room for "Alt+Shift or Super+Space" behind its radio button
        let list_w = (area.w - 78 - 232).clamp(120, lw + 60);
        self.enabled.rect = Rect::new(area.x, low + 18, list_w, 5 * 20 + 2);
        let bx = area.x + list_w + 8;
        self.add.rect = Rect::new(bx, low + 18, 70, 24);
        self.remove.rect = Rect::new(bx, low + 18 + 28, 70, 24);
        self.up.rect = Rect::new(bx, low + 18 + 56, 70, 24);
        self.down.rect = Rect::new(bx, low + 18 + 84, 70, 24);
        let sx = bx + 78;
        self.shortcut.rect = Rect::new(sx, low + 18, (area.x + area.w - sx).max(0), self.shortcut.height());
    }

    fn widgets(&mut self) -> Vec<&mut dyn Widget> {
        alloc::vec![
            &mut self.languages,
            &mut self.variants,
            &mut self.test,
            &mut self.enabled,
            &mut self.add,
            &mut self.remove,
            &mut self.up,
            &mut self.down,
            &mut self.shortcut,
        ]
    }

    fn event(&mut self, index: usize, ev: Ev, env: &mut Env) {
        let row = self.enabled.selected;
        match (index, ev) {
            (0, Ev::Changed) => {
                let group = self.languages.selected.unwrap_or(0);
                let current = keymap::current();
                self.fill_variants(
                    group,
                    Some(current).filter(|n| self.groups.get(group).is_some_and(|g| g.1.contains(n))),
                );
            }
            (1, Ev::Changed) => {
                if let Some(n) = self.selected_variant() {
                    settings::update(|s| {
                        s.layout = n;
                        s.layouts |= 1 << n;
                    });
                    trace::line(&format!("gui: settings layout: {}", keymap::layouts().get(n).map_or("", |l| l.code)));
                    env.changed();
                }
            }
            (2, Ev::Changed) => {
                let text = self.test.text();
                if text != self.reported {
                    trace::line(&format!("gui: settings test field: {text}"));
                    self.reported = text;
                }
            }
            (4, Ev::Activated) => {
                if let Some(n) = self.selected_variant().filter(|n| !self.order.contains(n)) {
                    let mut order = self.order.clone();
                    order.push(n);
                    self.store_order(order);
                    env.changed();
                }
            }
            (5, Ev::Activated) => {
                if let Some(n) = self.chosen_enabled().filter(|&n| n != keymap::current()) {
                    let order = self.order.iter().copied().filter(|&m| m != n).collect();
                    self.store_order(order);
                    env.changed();
                }
            }
            (6 | 7, Ev::Activated) => {
                let (from, to) = match (row, index) {
                    (Some(r), 6) if r > 0 => (r, r - 1),
                    (Some(r), 7) if r + 1 < self.order.len() => (r, r + 1),
                    _ => return,
                };
                let mut order = self.order.clone();
                order.swap(from, to);
                self.store_order(order);
                self.enabled.selected = Some(to);
                env.changed();
            }
            (8, Ev::Changed) => {
                let shortcut = SHORTCUTS.get(self.shortcut.selected).map_or(Shortcut::Both, |s| s.1);
                settings::update(|s| s.shortcut = shortcut);
                trace::line(&format!("gui: settings shortcut: {}", shortcut.name()));
                env.changed();
            }
            _ => {}
        }
        self.sync_lists();
    }

    fn sync(&mut self) {
        let s = settings::get();
        self.shortcut.selected = SHORTCUTS.iter().position(|x| x.1 == s.shortcut).unwrap_or(0);
        self.order = keymap::order();
        let group = self.group_of(s.layout);
        self.languages.selected = Some(group);
        self.fill_variants(group, Some(s.layout));
        self.sync_lists();
    }

    fn reset(&mut self, env: &mut Env) {
        let d = Settings::default();
        settings::update(|s| {
            s.layout = d.layout;
            s.layouts = d.layouts;
            s.layout_order = d.layout_order;
            s.shortcut = d.shortcut;
        });
        env.changed();
    }

    fn paint(&self, c: &mut Canvas, _ui: &Ui) {
        let a = self.area;
        let lw = (a.w - 10) * 2 / 5;
        c.label(a.x, a.y, "Language", 12, BLACK);
        c.label(a.x + lw + 10, a.y, "Layout (the chosen one is used at once)", ((a.w - lw - 10) / 8).max(0), BLACK);
        let low = a.y + 20 + LIST_ROWS * 20 + 10 + 24 + 26;
        c.label(a.x, low, "Enabled layouts, in switching order", 36, BLACK);
        let list_w = (a.w - 150).clamp(120, lw + 60);
        c.label(a.x + list_w + 8 + 78, low, "Switch layout with", 18, BLACK);
    }
}

impl Keyboard {
    /// The enabled list and the buttons follow `order`.
    fn sync_lists(&mut self) {
        self.order = keymap::order();
        self.fill_enabled();
        self.buttons();
    }
}
