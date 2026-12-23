//! The desktop's use of the input layer: the chord that leaves it, and where the keys go.

use super::*;
use crate::input::hook::{self, Action, HookId};
use crate::input::{Event, Mods, Source, Target};

/// Ctrl+Alt+Q: back to the text mode. Esc is not used for this: it belongs to the program in the window.
const LEAVE_MODS: u8 = Mods::CTRL | Mods::ALT;
/// The Q key: PS/2 scancode set 1 and HID usage.
const Q_PS2: u16 = 0x10;
const Q_USB: u16 = 0x14;

static LEAVE: AtomicBool = AtomicBool::new(false);
static SWITCH: AtomicBool = AtomicBool::new(false);
/// Ctrl+Shift+Esc: the Task Manager, also when a program in a window has the keys.
static TASKS: AtomicBool = AtomicBool::new(false);
const TAB_PS2: u16 = 0x0F;
const TAB_USB: u16 = 0x2B;

/// The Win key (PS/2: 0xE0 0x5B and 0x5C) and Ctrl+Esc open the start menu; the menu belongs to the desktop even
/// when a program in a window has the keys, so the hook hands it a `MENU` key.
const WIN_KEYS: [u16; 2] = [0x15B, 0x15C];
const ESC_PS2: u16 = 0x01;
const ESC_USB: u16 = 0x29;

fn desktop_keys(event: &Event) -> Action {
    match event {
        Event::Key(key) if key.chord(LEAVE_MODS, Q_PS2, Q_USB) => {
            LEAVE.store(true, Ordering::Release);
            Action::Consume
        }
        // before Ctrl+Esc, which it contains
        Event::Key(key) if !key.repeat && key.chord(Mods::CTRL | Mods::SHIFT, ESC_PS2, ESC_USB) => {
            TASKS.store(true, Ordering::Release);
            Action::Consume
        }
        Event::Key(key)
            if key.pressed
                && !key.repeat
                && (key.source == Source::Ps2 && WIN_KEYS.contains(&key.code)
                    || key.chord(Mods::CTRL, ESC_PS2, ESC_USB)) =>
        {
            input::send_char(Target::DESKTOP, text::MENU);
            Action::Consume
        }
        Event::Key(key) if !key.repeat && key.chord(Mods::ALT, TAB_PS2, TAB_USB) => {
            SWITCH.store(true, Ordering::Release);
            Action::Consume
        }
        _ => Action::Pass,
    }
}

/// Takes the pointer and the keys of the input layer for the desktop; the guard gives them back.
pub(super) struct Input {
    hook: Option<HookId>,
}

impl Input {
    pub(super) fn take() -> Input {
        LEAVE.store(false, Ordering::Release);
        TASKS.store(false, Ordering::Release);
        input::wanted_mouse(true);
        input::set_focus(Target::DESKTOP);
        Input { hook: hook::register(desktop_keys) }
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        if let Some(id) = self.hook.take() {
            hook::unregister(id);
        }
        input::wanted_mouse(false);
        input::route_serial(Target::CONSOLE); // a terminal's program may have had it
        input::set_focus(Target::console(crate::console::shown()));
        input::close(Target::DESKTOP);
        super::native_keys::focus(None);
    }
}

impl Desktop<'_> {
    /// The program window the keys go to: none while the start menu, a notice or a password box has them.
    fn key_window(&self) -> Option<u32> {
        let covered = self.start.open || self.notice.is_some() || self.login.is_some() || self.unlock_box_open();
        match self.windows.last().map(|w| w.app) {
            Some(App::Native(id)) if !covered => Some(id),
            _ => None,
        }
    }

    /// Keys go to the program of the terminal window on top, else to the desktop itself.
    pub(super) fn sync_focus(&self) {
        // keys held in a program window that lost the keys come up there
        super::native_keys::focus(self.key_window());
        let target = match self
            .windows
            .last()
            .map(|w| w.app)
            .filter(|_| !self.start.open && self.notice.is_none() && self.login.is_none())
        {
            Some(App::Terminal(n)) => match self.terms.get(n) {
                Some(Term { job: Some(id), .. }) => Target::job(*id),
                // a program of the terminal's shell reads the keys of its screen: they go there directly (also
                // the serial port's), so that it sees every key event; at the prompt the desktop hands them over
                Some(Term { slot: Some(slot), .. }) if process::has_foreground(Target::console(*slot)) => {
                    input::route_serial(Target::console(*slot));
                    Target::console(*slot)
                }
                _ => Target::DESKTOP,
            },
            _ => Target::DESKTOP,
        };
        input::set_focus(target);
    }

    /// Reads the events of the desktop. Bounded, so that a flood of pointer reports cannot stop the redraws.
    /// True if there were any.
    pub(super) fn read_input(&mut self) -> bool {
        self.sync_focus();
        let mut any = false;
        for _ in 0..256 {
            let Some(event) = input::next_event(Target::DESKTOP) else { break };
            match event {
                Event::Key(key) => {
                    if let Some(id) = self.key_window() {
                        super::native_keys::track(id, &key);
                    }
                    if let Some(c) = key.typed() {
                        self.key(c);
                    }
                }
                Event::Mouse(report) => self.pointer(report),
            }
            self.sync_focus(); // the event may have raised another window
            any = true;
        }
        // one line of autorun.txt at a time, once the terminal is free for it
        if self.login.is_none() && input::focus() == Target::DESKTOP {
            while let Some(c) = input::script::next() {
                self.key(c);
                any = true;
                if c == '\n' {
                    break;
                }
            }
        }
        if TASKS.swap(false, Ordering::AcqRel) {
            self.start.close();
            self.open_task_manager();
            any = true;
        }
        if SWITCH.swap(false, Ordering::AcqRel) {
            self.switch_window();
            any = true;
        }
        self.release_pointer_if_covered();
        if LEAVE.swap(false, Ordering::AcqRel) {
            self.quit = true;
            any = true;
        }
        any
    }
}
