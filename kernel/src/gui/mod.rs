//! The desktop (shell command `gui`): windows, taskbar, mouse cursor. One
//! polling event loop; a command typed in the terminal window runs on the worker
//! task. While it runs it owns `files`, so the file browser ignores input.

mod actions;
mod caption;
mod cursor;
mod draw;
mod explorer;
mod focus;
mod login;
mod menubar;
mod menukeys;
mod modal;
pub mod mouse;
mod msgbox;
pub mod native;
pub mod native_children;
pub mod native_common;
mod native_common_draw;
pub mod native_dialog;
mod native_draw;
pub mod native_ext;
pub mod native_focus;
pub mod native_keys;
pub mod native_listview;
pub mod native_menu;
pub mod native_mouse;
pub mod native_notify;
pub mod native_place;
pub mod native_scroll;
pub mod native_tabs;
mod native_widgets;
mod pointer;
mod present;
mod rat;
mod render;
mod resize;
mod scrollback;
mod settings;
mod slots;
mod startmenu;
mod taskmgr;
mod terminal;
mod termio;
pub mod theme;
mod trace;
mod tray;
mod viewer;
mod widgets;
mod window;

use crate::files::Files;
use crate::input::{self, Target};
use crate::{console, cpu, efi, println, process, shell, task, text, usb};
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
use window::Window;

const TITLE: i32 = 22;
const TASKBAR: i32 = 30;

static ACTIVE: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, PartialEq)]
enum App {
    Terminal(usize),
    Files,
    Viewer,
    Settings,
    TaskManager,
    Native(u32), // a program's window
}

struct Desktop<'a> {
    canvas: Canvas,
    files: *mut Files, // the desktop's own (the explorer's); the running command's while `running`
    runtime: &'a efi::RuntimeServices,
    job: Option<task::Handle>, // the desktop's running command (`gui.ds`); terminals run theirs in their shells
    running: bool,
    closing: Vec<u8>,            // screens of terminals whose shells were asked to end (slots.rs)
    power: Option<&'static str>, // a restart or shutdown that waits for the terminals to end
    windows: Vec<Window>,        // back to front; the last one has the keyboard
    hidden: Vec<Window>,         // minimised
    scrolling: bool,             // the left button is down after a press on a scroll bar or the settings
    grip: Option<(u32, bool)>,   // the program window that asked to hold the pointer, and whether it does
    terms: Vec<Term>,
    out: usize, // the terminal that gets what the kernel prints (the one that typed or runs the command)
    browser: Browser,
    viewer: Option<Viewer>,
    settings: Option<alloc::boxed::Box<settings::SettingsApp>>,
    taskmgr: Option<alloc::boxed::Box<taskmgr::TaskManager>>,
    natives: Vec<(u32, String, i32, i32)>, // windows of programs
    native_version: u64,
    x: i32,
    y: i32,
    buttons: u8,
    device: (i32, i32),       // where the pointing device is, not held back by a program's ClipCursor
    drag: Option<(i32, i32)>, // pointer offset in the top window's frame
    sizing: Option<resize::Sizing>, // a window's edge or corner is being dragged
    shown_pointer: resize::Pointer,
    start: Start,
    tray: Tray,
    notice: Option<MessageBox>,           // a modal message box
    menu_click: bool,                     // the button that is down went to a menu: no window gets it
    menu_top: Option<(u32, Option<App>)>, // the open menu's window and the window on top when it opened
    ctrl_letter: bool,                    // the character being typed is Ctrl and a letter
    alt_alone: bool,                      // Alt is down and nothing else happened: letting go selects the menu bar
    alt_held: bool,                       // Alt (not AltGr) is held with the key being typed
    login: Option<login::LoginScreen>,    // covers everything while the DerpOS login is on and nobody is in
    wallpaper: rat::Wallpaper,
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
        if let Some(i) = self.hidden.iter().position(|w| w.app == app) {
            let window = self.hidden.remove(i);
            if let App::Native(id) = window.app {
                native_place::set_minimised(id, false, window.restore.is_some());
            }
            self.windows.push(window);
            return;
        }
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
            App::Settings => (160, 40, resize::SETTINGS_SIZE.0, resize::SETTINGS_SIZE.1),
            App::TaskManager => (180, 60, 780, 520),
            App::Native(id) => {
                let (w, h) = self.natives.iter().find(|n| n.0 == id).map_or((300, 200), |n| (n.2, n.3));
                let (x, y) = native_place::origin(id);
                let top = TITLE + Window::menu_height(app);
                (x - 2, y - 2 - top, w + 4, h + 4 + top)
            }
        };
        let (w, h) = (w.min(width), h.min(height));
        let frame = Rect::new(x.clamp(0, width - w), y.clamp(0, height - h), w, h);
        self.windows.push(Window { app, frame, restore: None });
        if app == App::Files {
            self.refresh_browser();
        }
    }

    fn title(&self, app: App) -> String {
        use crate::i18n::{T, tr};
        String::from(match app {
            App::Terminal(0) => tr(T::Terminal),
            App::Terminal(n) => return alloc::format!("{} {}", tr(T::Terminal), n + 1),
            App::Files => tr(T::Files),
            App::Settings => tr(T::Settings),
            App::TaskManager => tr(T::TaskManager),
            App::Viewer => self
                .viewer
                .as_ref()
                .map_or(tr(T::Viewer), |v| if v.modified { tr(T::EditorChanged) } else { tr(T::Editor) }),
            App::Native(id) => {
                return self.natives.iter().find(|n| n.0 == id).map_or_else(String::new, |n| n.1.clone());
            }
        })
    }

    /// The explorer asks for a passphrase. The box is modal: a window that opens over it gets nothing of what is typed.
    fn unlock_box_open(&self) -> bool {
        self.browser.is_unlocking() && !self.running && self.windows.iter().any(|w| w.app == App::Files)
    }

    fn key(&mut self, c: char) {
        if self.login.is_some() {
            return self.login_key(c);
        }
        // the passphrase box takes every key while it is open (nothing else sees the passphrase)
        if self.unlock_box_open() {
            return self.browser.key(unsafe { &mut *self.files }, c);
        }
        if self.scroll_key(c) && !self.start.open {
            return;
        }
        if self.menu_key(c) || self.open_menu_key(c) {
            return;
        }
        let Some(window) = self.windows.last() else { return };
        let content = window.content();
        match window.app {
            App::Terminal(n) => self.type_in_terminal(n, c),
            App::Files if self.browser.is_typing() && !self.running => self.browser.key(unsafe { &mut *self.files }, c),
            App::Files if c == '\x08' && !self.running => self.browser.up(unsafe { &mut *self.files }),
            App::Files => {}
            App::Viewer => {
                if let Some(v) = &mut self.viewer {
                    v.key(unsafe { &mut *self.files }, content, c);
                }
                self.after_viewer();
            }
            App::Native(id) => self.program_window_key(id, c),
            App::Settings => self.settings_key(c),
            App::TaskManager => self.task_manager_key(c),
        }
    }

    /// Opens a window for every program window that appeared and closes the ones that are gone.
    fn sync_native(&mut self) {
        self.natives = native::list();
        let natives = &self.natives;
        for w in self.windows.iter().chain(&self.hidden) {
            if let App::Native(id) = w.app
                && !natives.iter().any(|n| n.0 == id)
            {
                // gone before the next key is read: what is typed after this line goes to the window below
                trace::line(&alloc::format!("gui: program window {id} closed"));
            }
        }
        self.hidden.retain(|w| match w.app {
            App::Native(id) => natives.iter().any(|n| n.0 == id),
            _ => true,
        });
        self.windows.retain(|w| match w.app {
            App::Native(id) => natives.iter().any(|n| n.0 == id),
            _ => true,
        });
        let new: Vec<u32> = self
            .natives
            .iter()
            .map(|n| n.0)
            .filter(|&id| !self.windows.iter().chain(&self.hidden).any(|w| w.app == App::Native(id)))
            .collect();
        for id in new {
            self.open(App::Native(id));
            // on top now, so it gets the keys (tests wait for this line instead of a fixed time)
            trace::line(&alloc::format!("gui: program window {id} opened"));
        }
    }

    /// Keeps the frames of program windows and the places programs know in step, in both directions.
    fn place_native(&mut self) {
        let (width, height) = (self.canvas.width, self.canvas.height - TASKBAR);
        for window in &mut self.windows {
            let App::Native(id) = window.app else { continue };
            let content = window.content();
            let Some((x, y, w, h)) = native_place::sync(id, (content.x, content.y)) else { continue };
            // the program's own move: part of the title bar stays within reach
            let top = TITLE + Window::menu_height(window.app);
            let (w, h) = ((w + 4).min(width), (h + 4 + top).min(height));
            let x = (x - 2).clamp(40 - w, (width - 40).max(40 - w));
            let y = (y - 2 - top).clamp(0, (height - TITLE).max(0));
            (window.frame, window.restore) = (Rect::new(x, y, w, h), None);
            let content = window.content();
            native_place::followed(id, (content.x, content.y));
        }
    }

    /// The pointer in a program's window: client coordinates for its messages (the picture may be scaled).
    fn native_point(&self, window: &Window) -> Option<u64> {
        let App::Native(id) = window.app else { return None };
        let size = self.natives.iter().find(|n| n.0 == id).map(|n| (n.2, n.3))?;
        let shown = window::shown(id, window.content(), size);
        let back =
            |at: i32, from: i32, to: i32| (i64::from(at) * i64::from(to) / i64::from(from.max(1))) as u64 & 0xFFFF;
        (shown.contains(self.x, self.y) && window.content().contains(self.x, self.y))
            .then(|| back(self.y - shown.y, shown.h, size.1) << 16 | back(self.x - shown.x, shown.w, size.0))
    }

    /// Taskbar buttons of the open windows, in a fixed order.
    fn task_buttons(&self) -> Vec<(App, Rect)> {
        let mut apps: Vec<App> = self.windows.iter().chain(&self.hidden).map(|w| w.app).collect();
        apps.sort_by_key(|a| match a {
            App::Terminal(n) => (0, *n),
            App::Files => (1, 0),
            App::Viewer => (2, 0),
            App::Settings => (2, 1),
            App::TaskManager => (2, 2),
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

    /// After the picture was turned: a canvas of the new shape, with the windows and the pointer brought inside.
    fn new_canvas(&mut self) {
        let Some((fb, width, height, stride, bgr)) = console::framebuffer() else { return };
        // SAFETY: the console's framebuffer, as when the desktop started
        self.canvas = unsafe { Canvas::new(fb, width, height, stride, bgr) };
        let (width, height) = (self.canvas.width, self.canvas.height);
        let screen = Rect::new(0, 0, width, height - TASKBAR);
        for window in self.windows.iter_mut().chain(&mut self.hidden) {
            match &mut window.restore {
                Some(old) => {
                    *old = old.inside(screen);
                    window.frame = screen;
                    window.resized();
                }
                None => window.frame = window.frame.inside(screen),
            }
        }
        self.x = self.x.min(width - 1);
        self.y = self.y.min(height - 1);
        self.device = (self.x, self.y);
        trace::line(&alloc::format!("gui: screen {width}x{height}"));
    }

    fn run(&mut self) {
        let (mut second, mut last_input) = (u64::MAX, 0);
        let mut last_render = 0;
        let mut turned = screen::generation();
        let mut disks = crate::block::generation();
        let mut unshown = false; // output that came after the last picture
        // leaving waits for the running command and for the terminals' shells to end
        while !self.quit || self.running || !self.closing.is_empty() || self.terms.iter().any(|t| t.slot.is_some()) {
            let mut input = false;
            self.finish_programs();
            let finished = self.job.as_ref().is_some_and(task::Handle::finished);
            if finished {
                self.finish_command();
            }
            if !self.running && crate::session::duress::pending() {
                // a duress credential at the login screen: the wipe ends the desktop with all its windows
                trace::line("gui: session wiped");
                // SAFETY: no command is running, so nothing else uses `files`
                crate::session::duress::finish(unsafe { &mut *self.files });
                self.quit = true;
                continue;
            }
            if !self.running {
                self.sync_login();
            }
            self.sync_native();
            self.follow_requests();
            self.drop_stale_menu();
            self.place_native();
            let native_changed = core::mem::replace(&mut self.native_version, native::version()) != native::version();
            input |= self.read_input();
            self.poll_terminals();
            let disks_changed =
                core::mem::replace(&mut disks, crate::block::generation()) != crate::block::generation();
            if disks_changed {
                self.refresh_browser();
            }
            screen::expire();
            let rotated = core::mem::replace(&mut turned, screen::generation()) != screen::generation();
            if rotated {
                self.new_canvas();
            }
            if !self.running {
                // programs in the background ask for files; no command uses them now
                shell::serve_background(unsafe { &mut *self.files });
            }
            unshown |= self.collect_output();
            let now = cpu::ticks();
            if input {
                last_input = now;
            }
            // output alone (commands of the terminals running side by side) redraws at most 30 times a second
            let redraw = input
                || rotated
                || finished
                || native_changed
                || disks_changed
                || (unshown && now - last_render >= cpu::TIMER_HZ / 30);
            if redraw || now / cpu::TIMER_HZ != second {
                second = now / cpu::TIMER_HZ;
                last_render = now;
                unshown = false;
                self.render();
            } else if self.running {
                task::yield_now();
            } else if now - last_input < cpu::TIMER_HZ / 5 && !crate::input::interrupt_driven() {
                // The PS/2 controller holds one byte: without its interrupt keep draining
                // while the mouse moves instead of sleeping until the next tick.
                core::hint::spin_loop();
            } else {
                // other threads get the CPU; an input event ends the wait early
                task::wait(task::DESKTOP_KEY, 1);
            }
        }
    }
}

/// `gui trace`: the desktop reports its state on the serial port, for the regression tests.
pub fn set_trace(on: bool) {
    trace::set(on);
}

/// A status line for the regression tests from a part of the kernel that works for the desktop.
pub fn report(text: &str) {
    trace::line(text);
}

/// Is the desktop running? Only then can a program open windows.
pub fn active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

use crate::screen;

/// Runs the desktop until Ctrl+Alt+Q or the menu's "Text mode".
pub fn run(runtime: &efi::RuntimeServices, files: &mut Files) {
    if !crate::session::policy::refuse_unless(crate::session::Right::Desktop) {
        return;
    }
    if ACTIVE.swap(true, Ordering::Relaxed) {
        println!("the desktop is already running (Ctrl+Alt+Q leaves it)");
        return;
    }
    match console::framebuffer() {
        Some((fb, width, height, stride, bgr)) if width >= 640 && height >= 480 => {
            let ps2 = mouse::enable();
            let keys = focus::Input::take();
            let setup = settings::setup_wanted(files);
            console::start_capture();
            let mut desktop = Desktop {
                canvas: unsafe { Canvas::new(fb, width, height, stride, bgr) },
                files,
                runtime,
                job: None,
                running: false,
                closing: Vec::new(),
                power: None,
                windows: Vec::new(),
                hidden: Vec::new(),
                scrolling: false,
                grip: None,
                terms: (0..shell::deskterm::MAX_TERMINALS).map(|_| Term::new()).collect(),
                out: 0,
                browser: Browser::new(),
                viewer: None,
                settings: None,
                taskmgr: None,
                natives: Vec::new(),
                menu_click: false,
                menu_top: None,
                ctrl_letter: false,
                alt_alone: false,
                alt_held: false,
                native_version: 0,
                x: width as i32 / 2,
                y: height as i32 / 2,
                buttons: 0,
                device: (width as i32 / 2, height as i32 / 2),
                drag: None,
                sizing: None,
                shown_pointer: resize::Pointer::default(),
                start: Start::default(),
                tray: Tray::new(),
                notice: None,
                login: None,
                wallpaper: rat::Wallpaper::new(),
                quit: false,
            };
            println!("DerpOS terminal. Type 'help'. Ctrl+Alt+Q returns to text mode.");
            if !ps2 && !usb::has_mouse() {
                println!("no mouse found");
            }
            desktop.open(App::Files);
            desktop.open(App::Terminal(0));
            if crate::resolution::on_trial() {
                desktop.open_settings(settings::Pg::Display); // the question whether to keep it
            } else if setup {
                desktop.open_setup();
            }
            desktop.start_autostart(); // the terminal's shell starts when `gui.ds` is done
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
