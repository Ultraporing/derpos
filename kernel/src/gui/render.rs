//! Draws the desktop: windows, taskbar, menus, message box, pointer.

use super::draw::{BLACK, Rect};
use super::tray::{self, Tray};
use super::widgets::Ui;
use super::{App, Desktop, TASKBAR, native, trace, window};
use crate::cpu;
use alloc::format;
use alloc::string::String;

impl Desktop<'_> {
    pub(super) fn render(&mut self) {
        self.take_notice();
        self.settings_service();
        self.task_manager_service();
        if !self.running
            && let Some(viewer) = &mut self.viewer
        {
            // the editor needs to know whether the volume takes writes (its Save and Remount buttons)
            let writable = unsafe { &*self.files }.volume_at(&viewer.place()).is_some_and(|v| v.1);
            viewer.set_writable(writable);
        }
        if self.tray.update(cpu::ticks() / cpu::TIMER_HZ) {
            trace::line(&format!("gui: clock {} {}", self.tray.time(), self.tray.date()));
        }
        if self.tray.recording_changed() {
            trace::line(if self.tray.recording() { "gui: REC shown" } else { "gui: REC gone" });
        }
        let (width, height) = (self.canvas.width, self.canvas.height);
        if let Some(name) = super::theme::changed() {
            trace::line(&format!("gui: theme {name}"));
        }
        let theme = super::theme::palette();
        super::theme::paint_desktop(&mut self.canvas, &mut self.wallpaper);
        self.canvas.label(width - 12 * 8, 10, "DerpOS 0.20", 11, theme.desktop_text);
        for (n, window) in self.windows.iter().enumerate() {
            let focused = n + 1 == self.windows.len();
            let title = self.title(window.app);
            let canvas = &mut self.canvas;
            canvas.fill(window.frame, theme.window);
            canvas.frame(window.frame, theme.window_edge);
            canvas.fill(window.title_bar(), if focused { theme.title_active } else { theme.title_inactive });
            canvas.label(window.frame.x + 8, window.frame.y + 5, &title, (window.frame.w - 76) / 8, theme.title_text);
            canvas.button(window.minimise_button(), "_", theme.face);
            if let Some(button) = window.maximise_button() {
                canvas.button(button, if window.restore.is_some() { "\u{2750}" } else { "\u{25A1}" }, theme.face);
            }
            canvas.button(window.close_button(), "x", theme.close);
            if let Some(grip) = window.grip() {
                for k in [4, 8, 12] {
                    canvas.fill(Rect::new(grip.x + grip.w - k, grip.y + grip.h - 2, k, 1), 0x606060);
                    canvas.fill(Rect::new(grip.x + grip.w - 2, grip.y + grip.h - k, 1, k), 0x606060);
                }
            }
            let content = window.content();
            match window.app {
                App::Terminal(n) => self.terms[n].terminal.draw(canvas, content, (self.x, self.y)),
                App::Files => {
                    self.browser.draw(canvas, content, (self.x, self.y));
                    self.browser.draw_bar(canvas, content, (self.x, self.y));
                }
                App::Viewer => {
                    if let Some(v) = &self.viewer {
                        v.draw(canvas, content, n + 1 == self.windows.len(), (self.x, self.y));
                    }
                }
                App::Settings => {
                    if let Some(app) = self.settings.as_mut() {
                        let ui = Ui { pointer: (self.x, self.y), down: self.buttons & 1 != 0 };
                        app.draw(canvas, content, &ui, cpu::ticks());
                    }
                }
                App::TaskManager => {
                    if let Some(app) = self.taskmgr.as_mut() {
                        let ui = Ui { pointer: (self.x, self.y), down: self.buttons & 1 != 0 };
                        app.draw(canvas, content, &ui);
                    }
                }
                App::Native(id) => {
                    let size = self.natives.iter().find(|n| n.0 == id).map_or((content.w, content.h), |n| (n.2, n.3));
                    let shown = window::fit(content, size);
                    if shown.w == size.0 && shown.h == size.1 {
                        native::pixels(id, |y, row| canvas.blit_row(shown.x, shown.y + y, row));
                    } else {
                        canvas.fill(content, 0x000000);
                        scaled(canvas, id, shown, size);
                    }
                    for ((x, y, w, h), text, kind, pressed, checked) in native::children(id) {
                        let r = Rect::new(content.x + x, content.y + y, w, h);
                        if kind == 2 {
                            canvas.fill(r, 0xFFFFFF);
                            canvas.frame(r, if pressed { 0x2060C0 } else { 0x808080 });
                            let shown = (w - 8) / 8;
                            let skip = (text.chars().count() as i32 + pressed as i32 - shown).max(0) as usize;
                            let visible: String = text.chars().skip(skip).collect();
                            canvas.label(r.x + 4, r.y + (h - 16).max(0) / 2, &visible, w - 8, 0x000000);
                            if pressed {
                                let caret = r.x + 4 + visible.chars().count() as i32 * 8;
                                canvas.fill(Rect::new(caret, r.y + 3, 1, (h - 6).max(1)), 0x000000);
                            }
                        } else if kind == 3 {
                            let b = Rect::new(r.x, r.y + (h - 13).max(0) / 2, 13, 13);
                            canvas.fill(b, if pressed { 0xD0D0D0 } else { 0xFFFFFF });
                            canvas.frame(b, 0x606060);
                            if checked {
                                canvas.fill(Rect::new(b.x + 3, b.y + 3, 7, 7), 0x000000);
                            }
                            canvas.label(r.x + 20, r.y + (h - 16).max(0) / 2, &text, (w - 20).max(0), 0x000000);
                        } else if kind == 1 {
                            canvas.button(r, &text, if pressed { 0xA0A0A0 } else { 0xE0E0E0 });
                        } else {
                            canvas.label(r.x, r.y + (h - 16).max(0) / 2, &text, w, 0x000000);
                        }
                    }
                }
            }
        }

        self.browser.draw_menu(&mut self.canvas, (self.x, self.y));
        let bar = Rect::new(0, height - TASKBAR, width, TASKBAR);
        self.canvas.fill(bar, theme.taskbar);
        self.canvas.fill(Rect::new(0, bar.y, width, 1), theme.taskbar_edge);
        self.start.draw_button(&mut self.canvas, bar.y);
        let top = self.windows.last().map(|w| w.app);
        for (app, r) in self.task_buttons() {
            let color = if top == Some(app) { theme.face_on } else { theme.face };
            let title = self.title(app);
            self.canvas.button(r, &title, color);
        }
        let pointer = (self.x, self.y);
        let layout = Tray::layout_button(bar);
        let clock = Tray::clock_button(bar).contains(pointer.0, pointer.1);
        self.tray.draw(&mut self.canvas, bar, layout.contains(pointer.0, pointer.1), clock, self.buttons & 1 != 0);
        if self.running {
            let busy = crate::i18n::tr(crate::i18n::T::Working);
            let cols = crate::text::columns(busy) as i32;
            self.canvas.label(width - tray::WIDTH - 8 - cols * 8, bar.y + 7, busy, cols, BLACK);
        }
        self.start.draw(&mut self.canvas, bar.y, pointer, self.buttons & 1 != 0);
        if let Some(notice) = &self.notice {
            notice.draw(&mut self.canvas, pointer, self.buttons & 1 != 0);
        }
        if let Some(login) = &self.login {
            login.draw(&mut self.canvas);
        }
        self.canvas.cursor(self.x, self.y);
        self.canvas.present();
    }
}

/// A program's picture stretched or shrunk to `to`, each pixel from the nearest one.
fn scaled(canvas: &mut super::draw::Canvas, id: u32, to: Rect, size: (i32, i32)) {
    let columns: alloc::vec::Vec<usize> =
        (0..to.w).map(|x| (i64::from(x) * i64::from(size.0) / i64::from(to.w)) as usize).collect();
    let mut line = alloc::vec![0u32; columns.len()];
    let mut next = 0; // the next row on the screen
    native::pixels(id, |y, row| {
        // rows of the screen that show source row y
        while next < to.h && i64::from(next) * i64::from(size.1) / i64::from(to.h) <= i64::from(y) {
            for (out, &x) in line.iter_mut().zip(&columns) {
                *out = row.get(x).copied().unwrap_or(0);
            }
            canvas.blit_row(to.x, to.y + next, &line);
            next += 1;
        }
    });
}
