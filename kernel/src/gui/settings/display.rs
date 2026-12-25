//! Display: rotation and zoom of the picture, and the resolution. "Apply" changes the picture on trial; without
//! "Keep" it goes back by itself, so that a choice that cannot be used does no harm. A resolution counts from the
//! next start and is on trial there (`resolution`); with a display device (virtio-gpu, standard VGA) it changes at
//! once.

use super::super::draw::{BLACK, Canvas, Rect};
use super::super::theme;
use super::super::trace;
use super::super::widgets::{Button, Ev, RadioGroup, Ui, Widget};
use super::{Env, Page};
use crate::i18n::{T, tr};
use crate::resolution::{self, Choice, State};
use crate::{console, display, screen, settings};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

const ROTATIONS: [&str; 4] = ["Normal", "90 degrees right", "Upside down", "90 degrees left"];
const ROW: i32 = 22;

pub struct Display {
    area: Rect,
    rotation: RadioGroup,
    zoom: RadioGroup,
    zooms: Vec<u16>,
    apply: Button,
    keep: Button,
    revert: Button,
    smaller: Button,
    larger: Button,
    set: Button,
    keep_size: Button,
    /// The desktop theme (`gui::theme`).
    theme: RadioGroup,
    sizes: Vec<(u32, u32)>,
    /// 0: the firmware's own mode, else `sizes[size - 1]`.
    size: usize,
    seen: u32,
}

impl Display {
    pub fn new() -> Display {
        let zooms: Vec<u16> = screen::zooms().collect();
        let names: Vec<_> = zooms.iter().map(|z| format!("{z} %")).collect();
        let names: Vec<&str> = names.iter().map(|n| n.as_str()).collect();
        let mut page = Display {
            area: Rect::new(0, 0, 0, 0),
            rotation: RadioGroup::new(&ROTATIONS),
            zoom: RadioGroup::new(&names),
            zooms,
            apply: Button::new("Apply"),
            keep: Button::new("Keep"),
            revert: Button::new("Revert"),
            smaller: Button::new("<"),
            larger: Button::new(">"),
            set: Button::new(if display::active() { "Set now" } else { "At next start" }),
            keep_size: Button::new("Keep resolution"),
            theme: RadioGroup::new(&[tr(T::ThemeClassic), tr(T::ThemeRat)]),
            sizes: if display::active() {
                display::modes()
            } else if cfg!(feature = "readonly") {
                Vec::new()
            } else {
                resolution::modes()
            },
            size: 0,
            seen: 0,
        };
        page.size = page.sizes.iter().position(|&s| Some(s) == current()).map_or(0, |i| i + 1);
        page.sync();
        page
    }

    fn chosen(&self) -> screen::Mode {
        let zoom = self.zooms.get(self.zoom.selected).copied().unwrap_or(100);
        screen::Mode { turns: self.rotation.selected as u8, zoom }
    }

    fn buttons(&mut self) {
        self.smaller.enabled = self.size > 0;
        self.larger.enabled = self.size < self.sizes.len();
        // a display device has no "firmware's" mode to go back to
        self.set.enabled = !self.sizes.is_empty() && (self.size > 0 || !display::active());
        self.keep_size.enabled = resolution::on_trial() || display::trial::seconds_left().is_some();
        let trial = screen::seconds_left().is_some();
        self.apply.enabled = !trial && self.chosen() != screen::mode();
        self.keep.enabled = trial;
        self.revert.enabled = trial;
    }
}

fn current() -> Option<(u32, u32)> {
    console::framebuffer().map(|f| (f.1 as u32, f.2 as u32))
}

impl Page for Display {
    fn layout(&mut self, area: Rect) {
        self.area = area;
        self.rotation.rect = Rect::new(area.x + 8, area.y + 78, 200, ROW * 4);
        self.zoom.rect = Rect::new(area.x + 224, area.y + 78, 100, ROW * self.zooms.len() as i32);
        let y = area.y + 78 + ROW * 5 + 36;
        self.apply.rect = Rect::new(area.x + 8, y, 90, 26);
        self.keep.rect = Rect::new(area.x + 106, y, 90, 26);
        self.revert.rect = Rect::new(area.x + 204, y, 90, 26);
        self.smaller.rect = Rect::new(area.x + 8, y + 56, 26, 26);
        self.larger.rect = Rect::new(area.x + 170, y + 56, 26, 26);
        self.set.rect = Rect::new(area.x + 204, y + 56, 120, 26);
        self.keep_size.rect = Rect::new(area.x + 8, y + 90, 140, 26);
        self.theme.rect = Rect::new(area.x + 340, area.y + 78, 140, ROW * 2);
    }

    fn widgets(&mut self) -> Vec<&mut dyn Widget> {
        alloc::vec![
            &mut self.rotation,
            &mut self.zoom,
            &mut self.apply,
            &mut self.keep,
            &mut self.revert,
            &mut self.smaller,
            &mut self.larger,
            &mut self.set,
            &mut self.keep_size,
            &mut self.theme,
        ]
    }

    fn event(&mut self, index: usize, _ev: Ev, env: &mut Env) {
        match index {
            2 if self.apply.enabled => {
                screen::try_out(self.chosen());
                trace::line("gui: display on trial");
            }
            3 if self.keep.enabled => {
                screen::keep();
                settings::update(|s| s.display = screen::mode());
                env.changed();
                trace::line("gui: display kept");
            }
            4 if self.revert.enabled => screen::revert(),
            5 if self.smaller.enabled => self.size -= 1,
            6 if self.larger.enabled => self.size += 1,
            7 if self.set.enabled && display::active() => {
                if let Some(&(width, height)) = self.size.checked_sub(1).and_then(|i| self.sizes.get(i)) {
                    // on trial: without "Keep resolution" it goes back by itself
                    match display::trial::try_mode(width, height) {
                        Ok(()) => trace::line(&format!("gui: display mode {width}x{height} on trial")),
                        Err(e) => trace::line(&format!("gui: display mode failed: {e}")),
                    }
                }
            }
            8 if self.keep_size.enabled && display::trial::seconds_left().is_some() => {
                display::trial::keep();
                if let Some((width, height)) = current() {
                    trace::line(&format!("gui: display mode {width}x{height} kept"));
                    // the firmware takes it at the next start too, if it offers it
                    env.resolution = Some(Choice { width, height, state: State::Keep });
                }
            }
            7 if self.set.enabled => {
                let chosen = self.size.checked_sub(1).and_then(|i| self.sizes.get(i));
                env.resolution = Some(match chosen {
                    Some(&(width, height)) => Choice { width, height, state: State::Try },
                    None => Choice { width: 0, height: 0, state: State::Off },
                });
            }
            8 if self.keep_size.enabled => {
                if let Some((width, height)) = current() {
                    env.resolution = Some(Choice { width, height, state: State::Keep });
                }
            }
            9 => {
                let theme = self.theme.selected.min(crate::gui::theme::THEMES.len() - 1) as u8;
                if settings::get().desktop_theme != theme {
                    settings::update(|s| s.desktop_theme = theme);
                    env.changed();
                    trace::line(&format!("gui: settings desktop theme: {}", crate::gui::theme::THEMES[theme as usize]));
                }
            }
            _ => {}
        }
        self.buttons();
    }

    fn sync(&mut self) {
        let mode = screen::mode();
        self.rotation.selected = mode.turns as usize;
        self.zoom.selected = self.zooms.iter().position(|&z| z == mode.zoom).unwrap_or(0);
        self.seen = screen::generation();
        self.theme.selected = settings::get().desktop_theme as usize;
        self.buttons();
    }

    fn tick(&mut self, _env: &mut Env) {
        if self.seen != screen::generation() {
            self.sync();
        }
        self.buttons();
    }

    fn paint(&self, c: &mut Canvas, _ui: &Ui) {
        let a = self.area;
        c.label(a.x, a.y + 2, "Display", 24, theme::palette().title_active);
        if let Some((_, width, height, ..)) = console::framebuffer() {
            c.label(a.x + 8, a.y + 30, &format!("Screen: {width} x {height}"), 40, BLACK);
        }
        c.label(a.x + 8, a.y + 58, "Rotation", 20, 0x404040);
        c.label(a.x + 224, a.y + 58, "Zoom", 10, 0x404040);
        c.label(a.x + 340, a.y + 58, tr(T::Theme), 20, 0x404040);
        if let Some(seconds) = screen::seconds_left() {
            let text = format!("Keep this? Going back in {seconds} s");
            c.label(a.x + 8, a.y + 78 + ROW * 5 + 10, &text, 40, 0xA02000);
        }
        let y = a.y + 78 + ROW * 5 + 36;
        let size_trial = display::trial::seconds_left();
        let title = if let Some(seconds) = size_trial {
            format!("Keep this resolution? Going back in {seconds} s")
        } else if resolution::on_trial() {
            String::from("Resolution on trial: keep it, or restart")
        } else if display::active() {
            format!("Resolution ({}: changes at once)", display::driver())
        } else {
            String::from("Resolution")
        };
        let warn = resolution::on_trial() || size_trial.is_some();
        c.label(a.x + 8, y + 36, &title, 44, if warn { 0xA02000 } else { 0x404040 });
        let monitors = display::monitors();
        if monitors.len() > 1 {
            let on = monitors.iter().filter(|m| m.2).count();
            let text = format!("Monitors: {} ({on} on, the others that are on mirror the first)", monitors.len());
            c.label(a.x + 8, y + 124, &text, 64, 0x404040);
        }
        let size = match self.size.checked_sub(1).and_then(|i| self.sizes.get(i)) {
            Some((width, height)) => format!("{width} x {height}"),
            None if display::active() => String::from("Choose one"),
            None => String::from("Firmware's"),
        };
        c.label(a.x + 48, y + 61, &size, 16, BLACK);
    }

    fn reset(&mut self, env: &mut Env) {
        settings::update(|s| {
            s.display = screen::Mode::PLAIN;
            s.desktop_theme = 0;
        });
        env.resolution = Some(Choice { width: 0, height: 0, state: State::Off });
        env.changed();
    }
}
