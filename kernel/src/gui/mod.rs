//! The desktop (shell command `gui`): windows, taskbar, mouse cursor. One
//! polling event loop; a command typed in the terminal window runs on the worker
//! task. While it runs it owns `files`, so the file browser ignores input.

mod actions;
mod draw;
mod explorer;
mod focus;
pub mod mouse;
mod msgbox;
pub mod native;
mod pointer;
mod render;
mod startmenu;
mod terminal;
mod termio;
mod trace;
mod tray;
mod viewer;

use crate::files::Files;
use crate::input::{self, Target};
use crate::{console, cpu, efi, print, println, process, shell, task, text, usb};
use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};
use draw::{Canvas, Rect};
use explorer::Browser;
use msgbox::MessageBox;
use startmenu::Start;
use termio::Term;
use tray::Tray;
use viewer::Viewer;

const TITLE: i32 = 22;
const TASKBAR: i32 = 30;
const MAX_TERMINALS: usize = 4;

static ACTIVE: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, PartialEq)]
enum App {
    Terminal(usize),
    Files,
    Viewer,
    Native(u32), // a program's window
}

struct Window {
    app: App,
    frame: Rect,
}

impl Window {
    fn title_bar(&self) -> Rect {
        Rect::new(self.frame.x + 2, self.frame.y + 2, self.frame.w - 4, TITLE)
    }

    fn close_button(&self) -> Rect {
        Rect::new(self.frame.x + self.frame.w - 22, self.frame.y + 4, 18, 18)
    }

    /// The corner that resizes the window.
    fn grip(&self) -> Option<Rect> {
        if matches!(self.app, App::Native(_)) {
            return None;
        }
        Some(Rect::new(self.frame.x + self.frame.w - 16, self.frame.y + self.frame.h - 16, 14, 14))
    }

    fn content(&self) -> Rect {
        Rect::new(self.frame.x + 2, self.frame.y + 2 + TITLE, self.frame.w - 4, self.frame.h - 4 - TITLE)
    }
}

struct Desktop<'a> {
    canvas: Canvas,
    files: *mut Files, // the running command's while `running`
    runtime: &'a efi::RuntimeServices,
    job: Option<task::Handle>, // the running command
    running: bool,
    windows: Vec<Window>, // back to front; the last one has the keyboard
    terms: Vec<Term>,
    out: usize, // the terminal that gets what the kernel prints (the one that typed or runs the command)
    browser: Browser,
    viewer: Option<Viewer>,
    natives: Vec<(u32, String, i32, i32)>, // windows of programs
    native_version: u64,
    x: i32,
    y: i32,
    left: bool,
    drag: Option<(i32, i32)>, // pointer offset in the top window's frame
    sizing: bool,             // the top window's corner is being dragged
    start: Start,
    tray: Tray,
    notice: Option<MessageBox>, // a modal message box
    quit: bool,
}

impl Desktop<'_> {
    fn refresh_browser(&mut self) {
        if !self.running {
            self.browser.refresh(unsafe { &mut *self.files });
        }
    }

    /// Opens a window, or raises it if it is open.
    fn open(&mut self, app: App) {
        self.drag = None;
        if let Some(i) = self.windows.iter().position(|w| w.app == app) {
            let window = self.windows.remove(i);
            self.windows.push(window);
            return;
        }
        let (width, height) = (self.canvas.width, self.canvas.height - TASKBAR);
        let (x, y, w, h) = match app {
            App::Terminal(n) => (8 + 36 * n as i32, 40 + 30 * n as i32, 652, 412),
            App::Files => (width - 616, 90, 608, 360),
            App::Viewer => (220, 180, 560, 360),
            App::Native(id) => {
                let n = self.windows.iter().filter(|w| matches!(w.app, App::Native(_))).count() as i32;
                let (w, h) = self.natives.iter().find(|n| n.0 == id).map_or((300, 200), |n| (n.2, n.3));
                (120 + 30 * n, 60 + 30 * n, w + 4, h + 4 + TITLE)
            }
        };
        let (w, h) = (w.min(width), h.min(height));
        let frame = Rect::new(x.clamp(0, width - w), y.clamp(0, height - h), w, h);
        self.windows.push(Window { app, frame });
        if app == App::Files {
            self.refresh_browser();
        }
    }

    fn title(&self, app: App) -> String {
        String::from(match app {
            App::Terminal(0) => "Terminal",
            App::Terminal(n) => return alloc::format!("Terminal {}", n + 1),
            App::Files => "Files",
            App::Viewer => self.viewer.as_ref().map_or("Viewer", |v| if v.modified { "Editor *" } else { "Editor" }),
            App::Native(id) => {
                return self.natives.iter().find(|n| n.0 == id).map_or_else(String::new, |n| n.1.clone());
            }
        })
    }

    fn key(&mut self, c: char) {
        if self.menu_key(c) {
            return;
        }
        let Some(window) = self.windows.last() else { return };
        let content = window.content();
        match window.app {
            App::Terminal(n) => self.type_in_terminal(n, c),
            App::Files if self.browser.is_renaming() && !self.running => {
                self.browser.key(unsafe { &mut *self.files }, c)
            }
            App::Files if c == '\x08' && !self.running => self.browser.up(unsafe { &mut *self.files }),
            App::Files => {}
            App::Viewer => {
                if let Some(v) = &mut self.viewer {
                    v.key(unsafe { &mut *self.files }, content, c);
                }
            }
            App::Native(id) => {
                if native::key(id, c) {
                    return;
                }
                let vk = match c {
                    '\r' | '\n' => 0x0D,
                    '\x08' => 0x08,
                    '\t' => 0x09,
                    '\x1b' => 0x1B,
                    ' ' => 0x20,
                    text::UP => 0x26,
                    text::DOWN => 0x28,
                    text::LEFT => 0x25,
                    text::RIGHT => 0x27,
                    text::DELETE => 0x2E,
                    text::HOME => 0x24,
                    text::END => 0x23,
                    c if c.is_ascii_alphanumeric() => c.to_ascii_uppercase() as u32,
                    _ => 0,
                };
                if vk != 0 {
                    native::post(id, native::WM_KEYDOWN, vk as u64, 1);
                }
                if !c.is_control() || matches!(c, '\r' | '\x08' | '\t') {
                    native::post(id, native::WM_CHAR, if c == '\n' { 13 } else { c as u64 }, 1);
                }
            }
        }
    }

    /// Opens a window for every program window that appeared and closes the ones that are gone.
    fn sync_native(&mut self) {
        self.natives = native::list();
        let natives = &self.natives;
        self.windows.retain(|w| match w.app {
            App::Native(id) => natives.iter().any(|n| n.0 == id),
            _ => true,
        });
        let new: Vec<u32> = self
            .natives
            .iter()
            .map(|n| n.0)
            .filter(|&id| !self.windows.iter().any(|w| w.app == App::Native(id)))
            .collect();
        for id in new {
            self.open(App::Native(id));
        }
    }

    /// The pointer in a program's window: client coordinates for its messages.
    fn native_point(&self, window: &Window) -> Option<u64> {
        let content = window.content();
        content
            .contains(self.x, self.y)
            .then(|| ((self.y - content.y) as u64 & 0xFFFF) << 16 | (self.x - content.x) as u64 & 0xFFFF)
    }

    /// Taskbar buttons of the open windows, in a fixed order.
    fn task_buttons(&self) -> Vec<(App, Rect)> {
        let mut apps: Vec<App> = self.windows.iter().map(|w| w.app).collect();
        apps.sort_by_key(|a| match a {
            App::Terminal(n) => (0, *n),
            App::Files => (1, 0),
            App::Viewer => (2, 0),
            App::Native(id) => (3, *id as usize),
        });
        // from the start button to the tray; the buttons shrink when there are many
        let room = self.canvas.width - tray::WIDTH - 100 - 110;
        let width = (room / apps.len().max(1) as i32 - 4).clamp(40, 120);
        apps.into_iter()
            .enumerate()
            .map(|(n, app)| {
                (app, Rect::new(100 + n as i32 * (width + 4), self.canvas.height - TASKBAR + 3, width, TASKBAR - 6))
            })
            .collect()
    }

    fn run(&mut self) {
        let (mut second, mut last_input) = (u64::MAX, 0);
        let mut last_render = 0;
        // leaving waits for the running command
        while !self.quit || self.running {
            let mut input = false;
            for (terminal, _, text) in process::take_finished() {
                if let Some(term) = self.terms.get_mut(terminal as usize) {
                    term.job = None;
                }
                console::print_for(terminal, &alloc::format!("{text}derp> "));
            }
            let finished = self.job.as_ref().is_some_and(task::Handle::finished);
            if finished {
                self.finish_command();
            }
            self.sync_native();
            let native_changed = core::mem::replace(&mut self.native_version, native::version()) != native::version();
            input |= self.read_input();
            if !self.running {
                // programs in the background ask for files; no command uses them now
                shell::serve_background(unsafe { &mut *self.files });
            }
            let output = self.collect_output();
            let now = cpu::ticks();
            if input {
                last_input = now;
            }
            // output of a running command redraws at most 20 times a second
            let redraw = input
                || finished
                || native_changed
                || (output && (!self.running || now - last_render >= cpu::TIMER_HZ / 20));
            if redraw || now / cpu::TIMER_HZ != second {
                second = now / cpu::TIMER_HZ;
                last_render = now;
                self.render();
            } else if self.running {
                task::yield_now();
            } else if now - last_input < cpu::TIMER_HZ / 5 {
                // The PS/2 controller holds one byte: keep draining while the
                // mouse moves instead of sleeping until the next tick.
                core::hint::spin_loop();
            } else {
                cpu::halt();
            }
        }
    }
}

/// `gui trace`: the desktop reports its state on the serial port, for the regression tests.
pub fn set_trace(on: bool) {
    trace::set(on);
}

/// Is the desktop running? Only then can a program open windows.
pub fn active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

/// Runs the desktop until Ctrl+Alt+Q or the menu's "Text mode".
pub fn run(runtime: &efi::RuntimeServices, files: &mut Files) {
    if ACTIVE.swap(true, Ordering::Relaxed) {
        println!("the desktop is already running (Ctrl+Alt+Q leaves it)");
        return;
    }
    match console::framebuffer() {
        Some((fb, width, height, stride, bgr)) if width >= 640 && height >= 480 => {
            let ps2 = mouse::enable();
            let keys = focus::Input::take();
            console::start_capture();
            let mut desktop = Desktop {
                canvas: unsafe { Canvas::new(fb, width, height, stride, bgr) },
                files,
                runtime,
                job: None,
                running: false,
                windows: Vec::new(),
                terms: alloc::vec![Term::new()],
                out: 0,
                browser: Browser::new(),
                viewer: None,
                natives: Vec::new(),
                native_version: 0,
                x: width as i32 / 2,
                y: height as i32 / 2,
                left: false,
                drag: None,
                sizing: false,
                start: Start::default(),
                tray: Tray::new(),
                notice: None,
                quit: false,
            };
            println!("DerpOS terminal. Type 'help'. Ctrl+Alt+Q returns to text mode.");
            if !ps2 && !usb::has_mouse() {
                println!("no mouse found");
            }
            print!("derp> ");
            desktop.open(App::Files);
            desktop.open(App::Terminal(0));
            desktop.run();
            drop(keys);
            mouse::disable();
            console::end_capture();
            println!("back in text mode");
        }
        _ => println!("gui: needs a framebuffer of at least 640x480"),
    }
    ACTIVE.store(false, Ordering::Relaxed);
}
