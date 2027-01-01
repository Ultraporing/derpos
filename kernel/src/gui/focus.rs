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
/// The set 1 code of the left Alt key.
pub(super) const LEFT_ALT: u16 = 0x38;

/// The Win key (PS/2: 0xE0 0x5B and 0x5C) and Ctrl+Esc open the start menu; the menu belongs to the desktop even
/// when a program in a window has the keys, so the hook hands it a `MENU` key.
const WIN_KEYS: [u16; 2] = [0x15B, 0x15C];
const ESC_PS2: u16 = 0x01;
const ESC_USB: u16 = 0x29;
const INSERT: u16 = 0x152;

/// A chord of the desktop used Alt (Alt+Tab): letting Alt go is then no tap for the menu bar. Kept by the hook, which
/// sees the keys in their order (the desktop may read Alt's press only after Tab was taken).
static ALT_CHORD: AtomicBool = AtomicBool::new(false);

pub(super) fn alt_chord() -> bool {
    ALT_CHORD.load(Ordering::Acquire)
}

fn desktop_keys(event: &Event) -> Action {
    // another key while Alt is held makes it a chord, also one that a hook or the desktop takes
    if let Event::Key(key) = event
        && key.pressed
        && !key.repeat
    {
        if crate::input::codes::set1(key) == LEFT_ALT {
            ALT_CHORD.store(false, Ordering::Release);
        } else if key.mods.has(Mods::ALT) {
            ALT_CHORD.store(true, Ordering::Release);
        }
    }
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
    pub(super) fn key_window(&self) -> Option<u32> {
        let covered = self.start.open || self.notice.is_some() || self.login.is_some() || self.unlock_box_open();
        match self.windows.last().map(|w| w.app) {
            Some(App::Native(id)) if !covered && !super::modal::disabled(id) => Some(id),
            _ => None,
        }
    }

    /// Keys go to the program of the terminal window on top, else to the desktop itself.
    pub(super) fn sync_focus(&self) {
        // keys held in a program window that lost the keys come up there
        super::native_keys::focus(self.key_window());
        super::native_focus::activate(self.key_window());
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

    /// Shift+Insert or Ctrl+Shift+V over a terminal pastes the clipboard: true if the key did that.
    fn paste_chord(&mut self, key: &crate::input::KeyEvent) -> bool {
        let ctrl_v = key.mods.has(Mods::CTRL | Mods::SHIFT) && key.typed() == Some('\x16');
        let insert = key.mods.has(Mods::SHIFT) && crate::input::codes::set1(key) == INSERT;
        // a box or menu over the terminal has the keys
        let covered = self.start.open
            || self.notice.is_some()
            || self.login.is_some()
            || self.unlock_box_open()
            || super::native_menu::shown().is_some();
        if !key.pressed || !(ctrl_v || insert) || covered || self.key_window().is_some() {
            return false;
        }
        let Some(App::Terminal(n)) = self.windows.last().map(|w| w.app) else { return false };
        self.paste_into_terminal(n);
        true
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
                    let bits = [Mods::SHIFT, Mods::CTRL, Mods::ALT].into_iter().filter(|&m| key.mods.has(m));
                    super::native::set_key_mods(bits.fold(0, |all, m| all | m));
                    // while a menu is open its keys do not go down in the program
                    if let Some(id) = self.key_window()
                        && (!key.pressed || super::native_menu::shown().is_none())
                    {
                        super::native_keys::track(id, &key);
                    }
                    self.menu_key_event(&key);
                    if self.paste_chord(&key) {
                    } else if let Some(c) = key.typed() {
                        self.alt_held = key.mods.has(Mods::ALT) && !key.mods.has(Mods::ALTGR);
                        self.ctrl_letter = super::native_keys::ctrl_letter(&key);
                        self.key(c);
                        (self.alt_held, self.ctrl_letter) = (false, false);
                    }
                    super::native::set_key_mods(0);
                }
                Event::Mouse(report) => self.pointer(report),
            }
            self.drop_stale_menu();
            self.sync_focus(); // the event may have raised another window
            any = true;
        }
        self.feed_paste();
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
        self.keep_modal_on_top();
        self.release_pointer_if_covered();
        if LEAVE.swap(false, Ordering::AcqRel) {
            self.quit = true;
            any = true;
        }
        any
    }
}
