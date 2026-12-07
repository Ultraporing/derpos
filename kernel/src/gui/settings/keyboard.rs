//! Keyboard: two lists as in the Ubuntu installer (languages on the left, the layouts of one language on the
//! right), a field to try the keyboard, the layouts the shortcut switches between and the shortcut.
//!
//! Choosing a layout in the right list makes it the active one at once (so that the test field shows it). The list
//! of enabled layouts and the shortcut are changed with Add, Remove and the radio buttons and take effect with
//! Apply, which also saves.

use super::super::draw::{BLACK, Canvas, Rect};
use super::super::trace;
use super::super::widgets::{Button, Ev, Item, ListBox, RadioGroup, TextField, Ui, Widget};
use super::{Env, Page};
use crate::keymap::{self, Shortcut};
use crate::settings;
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
    shortcut: RadioGroup,
    apply: Button,
    /// The layouts of the enabled list and the choice of the radio buttons, not applied yet.
    mask: u32,
    pending: bool,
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
            shortcut: RadioGroup::new(&SHORTCUTS.map(|s| s.0)),
            apply: Button::new("Apply"),
            mask: 0,
            pending: false,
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
        let items = (0..layouts.len())
            .filter(|&n| self.mask >> n & 1 != 0)
            .filter_map(|n| layouts.get(n).map(|l| (n, l)))
            .map(|(n, l)| Item::with_extra(l.name, if n == current { "active" } else { "" }))
            .collect();
        let chosen = self.enabled.selected;
        self.enabled.items = items;
        self.enabled.selected = chosen.filter(|&n| n < self.enabled.items.len());
    }

    /// The layout (index into `keymap::layouts()`) of row `row` of the enabled list.
    fn enabled_layout(&self, row: usize) -> Option<usize> {
        (0..keymap::layouts().len()).filter(|&n| self.mask >> n & 1 != 0).nth(row)
    }

    fn selected_variant(&self) -> Option<usize> {
        let group = self.groups.get(self.languages.selected?)?;
        group.1.get(self.variants.selected?).copied()
    }

    fn buttons(&mut self) {
        let choice = self.enabled.selected.and_then(|r| self.enabled_layout(r));
        self.add.enabled = self.selected_variant().is_some_and(|n| self.mask >> n & 1 == 0);
        self.remove.enabled = choice.is_some_and(|n| n != keymap::current()) && self.mask.count_ones() > 1;
    }

    fn apply_now(&mut self, env: &mut Env) {
        let (mask, shortcut) = (self.mask, SHORTCUTS.get(self.shortcut.selected).map_or(Shortcut::Both, |s| s.1));
        settings::update(|s| {
            s.layouts = mask;
            s.shortcut = shortcut;
        });
        self.pending = false;
        let codes: Vec<&str> = keymap::layouts()
            .iter()
            .enumerate()
            .filter(|(n, _)| self.mask >> n & 1 != 0)
            .map(|(_, l)| l.code)
            .collect();
        trace::line(&format!(
            "gui: settings keyboard applied: layouts={} shortcut={}",
            codes.join(","),
            shortcut.name()
        ));
        env.changed();
        env.save_now = true;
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
        self.enabled.rect = Rect::new(area.x, low + 18, lw + 20, 4 * 20 + 2);
        self.add.rect = Rect::new(area.x, low + 18 + 4 * 20 + 8, 80, 26);
        self.remove.rect = Rect::new(area.x + 88, low + 18 + 4 * 20 + 8, 80, 26);
        let rx = area.x + lw + 40;
        self.shortcut.rect = Rect::new(rx, low + 18, (area.w - lw - 40).max(0), self.shortcut.height());
        self.apply.rect = Rect::new(area.x + area.w - 100, low + 18 + self.shortcut.height() + 8, 100, 26);
    }

    fn widgets(&mut self) -> Vec<&mut dyn Widget> {
        alloc::vec![
            &mut self.languages,
            &mut self.variants,
            &mut self.test,
            &mut self.enabled,
            &mut self.add,
            &mut self.remove,
            &mut self.shortcut,
            &mut self.apply,
        ]
    }

    fn event(&mut self, index: usize, ev: Ev, env: &mut Env) {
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
                    self.mask |= 1 << n;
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
                if let Some(n) = self.selected_variant() {
                    self.mask |= 1 << n;
                    self.pending = true;
                }
            }
            (5, Ev::Activated) => {
                if let Some(n) = self.enabled.selected.and_then(|r| self.enabled_layout(r)) {
                    self.mask &= !(1 << n);
                    self.pending = true;
                }
            }
            (6, Ev::Changed) => self.pending = true,
            (7, Ev::Activated) => self.apply_now(env),
            _ => {}
        }
        self.fill_enabled();
        self.buttons();
    }

    fn sync(&mut self) {
        let s = settings::get();
        if !self.pending {
            self.mask = s.layouts;
            self.shortcut.selected = SHORTCUTS.iter().position(|x| x.1 == s.shortcut).unwrap_or(0);
        } else {
            self.mask |= 1 << s.layout;
        }
        let group = self.group_of(s.layout);
        self.languages.selected = Some(group);
        self.fill_variants(group, Some(s.layout));
        self.fill_enabled();
        self.buttons();
    }

    fn paint(&self, c: &mut Canvas, _ui: &Ui) {
        let a = self.area;
        let lw = (a.w - 10) * 2 / 5;
        c.label(a.x, a.y, "Language", 12, BLACK);
        c.label(a.x + lw + 10, a.y, "Layout (the active one is used at once)", ((a.w - lw - 10) / 8).max(0), BLACK);
        let low = a.y + 20 + LIST_ROWS * 20 + 10 + 24 + 26;
        c.label(a.x, low, "Enabled layouts", 16, BLACK);
        c.label(a.x + lw + 40, low, "Switch layout with", 18, BLACK);
        let note = if self.pending { "Add, Remove and the shortcut wait for Apply" } else { "" };
        c.label(a.x, low + 18 + 4 * 20 + 40, note, ((a.w - 110) / 8).max(0), 0x404040);
    }
}
