//! The desktop (shell command `gui`): windows, taskbar, mouse cursor. One
//! polling event loop; a command typed in the terminal window runs on the worker
//! task. While it runs it owns `files`, so the file browser ignores input.

mod browser;
mod draw;
pub mod mouse;
pub mod native;
mod terminal;

use crate::files::Files;
use crate::{console, cpu, efi, keyboard, print, println, process, serial, shell, task, text, usb};
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use browser::{Browser, Viewer};
use core::sync::atomic::{AtomicBool, Ordering};
use draw::{BLACK, Canvas, Rect, WHITE};
use terminal::Terminal;

const TITLE: i32 = 22;
const TASKBAR: i32 = 30;
const MENU: [&str; 4] = ["Terminal", "New terminal", "Files", "Text mode"];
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

/// One terminal window's text, the line being typed and what was typed during a command.
struct Term {
    terminal: Terminal,
    line: String, // command being typed
    back: usize,  // steps back in the history while browsing it
    typed_ahead: VecDeque<char>,
    job: Option<u32>, // a program this terminal runs: keys go to it
}

impl Term {
    fn new() -> Term {
        Term { terminal: Terminal::new(), line: String::new(), back: 0, typed_ahead: VecDeque::new(), job: None }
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
    menu: bool,
    quit: bool,
}

impl Desktop<'_> {
    fn refresh_browser(&mut self) {
        if !self.running {
            self.browser.refresh(unsafe { &mut *self.files });
        }
    }

    /// Runs a command line on the worker task.
    fn start_command(&mut self, line: String) {
        let (files, runtime) = (self.files as usize, self.runtime as *const efi::RuntimeServices as usize);
        // firmware runtime calls stay on the boot CPU, where the desktop runs
        let inline = matches!(line.trim(), "reboot" | "shutdown" | "poweroff-acpi");
        let job = move || {
            // Sound because the desktop does not touch `files` while the job
            // runs, and does not return before it has finished.
            let (files, runtime) = unsafe { (&mut *(files as *mut Files), &*(runtime as *const efi::RuntimeServices)) };
            shell::execute(&line, runtime, files);
        };
        if inline {
            job();
            print!("derp> ");
        } else {
            self.job = Some(task::spawn(job));
            self.running = true;
        }
    }

    /// The command is done: prompt, new listing, keys typed meanwhile.
    fn finish_command(&mut self) {
        self.running = false;
        self.job = None;
        self.collect_output();
        print!("derp> ");
        if self.windows.iter().any(|w| w.app == App::Files) {
            self.refresh_browser();
        }
        for n in 0..self.terms.len() {
            while !self.running {
                let Some(c) = self.terms[n].typed_ahead.pop_front() else { break };
                self.type_in_terminal(n, c);
            }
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
            App::Terminal(n) => (40 + 36 * n as i32, 40 + 30 * n as i32, 652, 412),
            App::Files => (width - 520, 90, 480, 360),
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

    /// Hands printed text to the terminals: a tag character says which one the rest is for.
    fn feed(&mut self, text: &[char]) {
        let mut target = self.out;
        for &c in text {
            let tag = (c as u32).wrapping_sub(console::TAG_BASE);
            if tag < 256 {
                target = if tag as usize >= self.terms.len() { self.out } else { tag as usize };
            } else {
                self.terms[target].terminal.feed(c);
            }
        }
    }

    /// Moves what the kernel printed into the terminal window.
    fn collect_output(&mut self) -> bool {
        let output = console::take_capture();
        self.feed(&output);
        !output.is_empty()
    }

    /// A key for terminal `n`. While a command runs (in any terminal) it is kept for later.
    fn type_in_terminal(&mut self, n: usize, c: char) {
        if let Some(id) = self.terms[n].job {
            if c != text::UP && c != text::DOWN {
                process::job_key(id, c);
            }
            return;
        }
        if self.running {
            if self.terms[n].typed_ahead.len() < 256 {
                self.terms[n].typed_ahead.push_back(c);
            }
            return;
        }
        if self.out != n {
            self.collect_output(); // what is left belongs to the one before
            self.out = n;
        }
        match c {
            text::UP => {
                if let Some(old) = shell::recall(self.terms[n].back + 1) {
                    self.terms[n].back += 1;
                    shell::replace_line(&mut self.terms[n].line, &old);
                }
            }
            text::DOWN => {
                if self.terms[n].back > 0 {
                    self.terms[n].back -= 1;
                    let back = self.terms[n].back;
                    shell::replace_line(&mut self.terms[n].line, &shell::recall(back).unwrap_or_default());
                }
            }
            '\r' | '\n' => {
                console::put('\n');
                let line = core::mem::take(&mut self.terms[n].line);
                shell::remember(&line);
                self.terms[n].back = 0;
                self.collect_output();
                console::set_origin(n as u8);
                let words = crate::pipe::words(line.trim());
                // a program with nothing piped or redirected has its own thread: terminals run them side by side
                if words.first().map(String::as_str) == Some("run")
                    && words.len() > 1
                    && words.last().map(String::as_str) != Some("&")
                    && !line.contains(['|', '>'])
                {
                    match process::start_interactive(words[1..].to_vec(), n as u8) {
                        Ok(id) => self.terms[n].job = Some(id),
                        Err(e) => print!("error: {e}\nderp> "),
                    }
                } else {
                    self.start_command(line);
                }
            }
            '\x08' | '\x7F' => console::erase(text::erase_char(&mut self.terms[n].line)),
            c => {
                if text::type_char(&mut self.terms[n].line, c) {
                    console::put(c);
                }
            }
        }
    }

    fn key(&mut self, c: char) {
        if c == '\x1b' {
            self.quit = true;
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

    /// A program opened in the file browser runs in the topmost terminal, as if its path was typed after `run`.
    fn launch_program(&mut self) {
        let Some(path) = self.browser.launch.take() else { return };
        let terminal =
            self.windows.iter().rev().find_map(|w| if let App::Terminal(n) = w.app { Some(n) } else { None });
        if let Some(n) = terminal {
            for c in alloc::format!(
                "run \"{path}\"
"
            )
            .chars()
            {
                self.type_in_terminal(n, c);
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

    fn menu_button(&self) -> Rect {
        Rect::new(3, self.canvas.height - TASKBAR + 3, 72, TASKBAR - 6)
    }

    fn menu_entry(&self, n: usize) -> Rect {
        let top = self.canvas.height - TASKBAR - MENU.len() as i32 * 26;
        Rect::new(3, top + n as i32 * 26, 140, 26)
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
        apps.into_iter()
            .enumerate()
            .map(|(n, app)| (app, Rect::new(84 + n as i32 * 124, self.canvas.height - TASKBAR + 3, 120, TASKBAR - 6)))
            .collect()
    }

    /// The left button went down at the pointer.
    fn press(&mut self) {
        let (x, y) = (self.x, self.y);
        if core::mem::take(&mut self.menu) {
            match (0..MENU.len()).find(|&n| self.menu_entry(n).contains(x, y)) {
                Some(0) => self.open(App::Terminal(0)),
                Some(1) if self.terms.len() < MAX_TERMINALS => {
                    let mut term = Term::new();
                    for c in "derp> ".chars() {
                        term.terminal.feed(c);
                    }
                    self.terms.push(term);
                    self.open(App::Terminal(self.terms.len() - 1));
                }
                Some(1) => {}
                Some(2) => self.open(App::Files),
                Some(_) => self.quit = true,
                None => {} // closes the menu
            }
            return;
        }
        if y >= self.canvas.height - TASKBAR {
            if self.menu_button().contains(x, y) {
                self.menu = true;
            } else if let Some((app, _)) = self.task_buttons().into_iter().find(|(_, r)| r.contains(x, y)) {
                self.open(app);
            }
            return;
        }
        let Some(i) = self.windows.iter().rposition(|w| w.frame.contains(x, y)) else { return };
        let window = self.windows.remove(i);
        if window.close_button().contains(x, y) {
            if let App::Native(id) = window.app {
                // the program decides (WM_CLOSE), the window stays until it destroys it
                native::post(id, native::WM_CLOSE, 0, 0);
                self.windows.push(window);
                return;
            }
            if window.app == App::Viewer {
                self.viewer = None;
            }
            return;
        }
        let (app, content) = (window.app, window.content());
        if window.grip().is_some_and(|g| g.contains(x, y)) {
            self.sizing = true;
            self.windows.push(window);
            return;
        }
        if window.title_bar().contains(x, y) {
            self.drag = Some((x - window.frame.x, y - window.frame.y));
        }
        self.windows.push(window);
        if !content.contains(x, y) {
            return;
        }
        match app {
            App::Terminal(_) => {}
            App::Native(id) => {
                if let Some(point) = self.native_point(self.windows.last().unwrap()) {
                    native::mouse(id, native::WM_LBUTTONDOWN, 1, (point & 0xFFFF) as i32, (point >> 16) as i32);
                }
            }
            App::Files if self.running => {}
            App::Files => {
                self.collect_output();
                let viewer = self.browser.click(unsafe { &mut *self.files }, content, x, y);
                // mounting from the browser prints: keep it off the prompt line
                // and show the prompt and the typed text again
                let output = console::take_capture();
                if !output.is_empty() {
                    let n = self.out;
                    self.terms[n].terminal.feed('\n');
                    self.feed(&output);
                    // not via the console: serial has had its prompt already
                    let line = self.terms[n].line.clone();
                    for c in "derp> ".chars().chain(line.chars()) {
                        self.terms[n].terminal.feed(c);
                    }
                }
                if let Some(viewer) = viewer {
                    // a new file replaces the one shown
                    self.viewer = Some(viewer);
                    self.open(App::Viewer);
                }
                self.launch_program();
            }
            App::Viewer => {
                if let Some(v) = &mut self.viewer {
                    v.click(unsafe { &mut *self.files }, content, x, y);
                }
            }
        }
    }

    /// The button went up after it had grabbed a row of the file browser.
    fn drop(&mut self) {
        let content = self.windows.iter().find(|w| w.app == App::Files).map(|w| w.content());
        let Some(content) = content.filter(|_| !self.running) else {
            self.browser.release_nowhere();
            return;
        };
        self.collect_output();
        let viewer = self.browser.release(unsafe { &mut *self.files }, content, self.x, self.y);
        if let Some(viewer) = viewer {
            self.viewer = Some(viewer);
            self.open(App::Viewer);
        }
        self.launch_program();
    }

    fn pointer(&mut self, event: mouse::Event) {
        self.x = (self.x + event.dx).clamp(0, self.canvas.width - 1);
        self.y = (self.y + event.dy).clamp(0, self.canvas.height - 1);
        let was_down = core::mem::replace(&mut self.left, event.left);
        if event.left && !was_down {
            self.press();
        }
        if let Some(App::Native(id)) = self.windows.last().map(|w| w.app) {
            let point = self.native_point(self.windows.last().unwrap());
            if let Some(point) = point {
                let (x, y) = ((point & 0xFFFF) as i32, (point >> 16) as i32);
                if !event.left && was_down {
                    native::mouse(id, native::WM_LBUTTONUP, 0, x, y);
                } else if event.dx != 0 || event.dy != 0 {
                    native::mouse(id, native::WM_MOUSEMOVE, event.left as u64, x, y);
                }
            }
        }
        if !event.left {
            self.drag = None;
            self.sizing = false;
            if was_down && self.browser.holding() {
                self.drop();
            }
        }
        if self.sizing {
            let (screen_w, screen_h) = (self.canvas.width, self.canvas.height - TASKBAR);
            if let Some(window) = self.windows.last_mut() {
                window.frame.w = (self.x - window.frame.x + 8)
                    .clamp(300.min(screen_w), (screen_w - window.frame.x).max(300.min(screen_w)));
                window.frame.h = (self.y - window.frame.y + 8)
                    .clamp(180.min(screen_h), (screen_h - window.frame.y).max(180.min(screen_h)));
            }
        }
        if let (Some((ox, oy)), Some(window)) = (self.drag, self.windows.last_mut()) {
            // part of the title bar must stay reachable
            window.frame.x = (self.x - ox).clamp(60 - window.frame.w, self.canvas.width - 60);
            window.frame.y = (self.y - oy).clamp(0, self.canvas.height - TASKBAR - TITLE);
        }
    }

    fn render(&mut self) {
        let (width, height) = (self.canvas.width, self.canvas.height);
        self.canvas.fill(Rect::new(0, 0, width, height), 0x2A5A7A);
        self.canvas.label(width - 12 * 8, 10, "DerpOS 0.14", 11, 0x9CC0D8);
        for (n, window) in self.windows.iter().enumerate() {
            let focused = n + 1 == self.windows.len();
            let title = self.title(window.app);
            let canvas = &mut self.canvas;
            canvas.fill(window.frame, 0xC0C0C0);
            canvas.frame(window.frame, 0x202020);
            canvas.fill(window.title_bar(), if focused { 0x1C3F94 } else { 0x707880 });
            canvas.label(window.frame.x + 8, window.frame.y + 5, &title, (window.frame.w - 36) / 8, WHITE);
            canvas.button(window.close_button(), "x", 0xE08080);
            if let Some(grip) = window.grip() {
                for k in [4, 8, 12] {
                    canvas.fill(Rect::new(grip.x + grip.w - k, grip.y + grip.h - 2, k, 1), 0x606060);
                    canvas.fill(Rect::new(grip.x + grip.w - 2, grip.y + grip.h - k, 1, k), 0x606060);
                }
            }
            let content = window.content();
            match window.app {
                App::Terminal(n) => self.terms[n].terminal.draw(canvas, content),
                App::Files => self.browser.draw(canvas, content),
                App::Viewer => {
                    if let Some(v) = &self.viewer {
                        v.draw(canvas, content, n + 1 == self.windows.len());
                    }
                }
                App::Native(id) => {
                    native::pixels(id, |y, row| canvas.blit_row(content.x, content.y + y, row));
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

        let bar = Rect::new(0, height - TASKBAR, width, TASKBAR);
        self.canvas.fill(bar, 0xC0C0C0);
        self.canvas.fill(Rect::new(0, bar.y, width, 1), WHITE);
        let button = self.menu_button();
        self.canvas.button(button, "DerpOS", if self.menu { 0x90A8D0 } else { 0xE0E0E0 });
        let top = self.windows.last().map(|w| w.app);
        for (app, r) in self.task_buttons() {
            let color = if top == Some(app) { 0x90A8D0 } else { 0xE0E0E0 };
            let title = self.title(app);
            self.canvas.button(r, &title, color);
        }
        let seconds = cpu::ticks() / cpu::TIMER_HZ;
        let busy = if self.running { "working...   " } else { "" };
        let status = format!("{busy}Esc: text mode   up {}:{:02}", seconds / 60, seconds % 60);
        self.canvas.label(width - 8 - status.len() as i32 * 8, bar.y + 7, &status, 40, BLACK);

        if self.menu {
            for (n, name) in MENU.iter().enumerate() {
                let r = self.menu_entry(n);
                let hover = r.contains(self.x, self.y);
                self.canvas.button(r, name, if hover { 0x90A8D0 } else { 0xE8E8E8 });
            }
        }
        self.canvas.cursor(self.x, self.y);
        self.canvas.present();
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
            while let Some(c) = keyboard::get().or_else(usb::get_char).or_else(serial::get) {
                self.key(c);
                input = true;
            }
            // bounded, so that a mouse that never pauses cannot stop redraws
            for _ in 0..64 {
                keyboard::poll();
                let Some(event) = mouse::get().or_else(usb::get_mouse) else { break };
                self.pointer(event);
                input = true;
            }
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

/// Is the desktop running? Only then can a program open windows.
pub fn active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

/// Runs the desktop until Esc or the menu's "Text mode".
pub fn run(runtime: &efi::RuntimeServices, files: &mut Files) {
    if ACTIVE.swap(true, Ordering::Relaxed) {
        println!("the desktop is already running (Esc leaves it)");
        return;
    }
    match console::framebuffer() {
        Some((fb, width, height, stride, bgr)) if width >= 640 && height >= 480 => {
            let ps2 = mouse::enable();
            while usb::get_mouse().is_some() {} // movement from before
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
                menu: false,
                quit: false,
            };
            println!("DerpOS terminal. Type 'help'. Esc returns to text mode.");
            if !ps2 && !usb::has_mouse() {
                println!("no mouse found");
            }
            print!("derp> ");
            desktop.open(App::Files);
            desktop.open(App::Terminal(0));
            desktop.run();
            mouse::disable();
            console::end_capture();
            println!("back in text mode");
        }
        _ => println!("gui: needs a framebuffer of at least 640x480"),
    }
    ACTIVE.store(false, Ordering::Relaxed);
}
