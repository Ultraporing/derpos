//! The desktop's use of the input layer: the chord that leaves it, and where the keys go.

use super::*;
use crate::input::hook::{self, Action, HookId};
use crate::input::{Event, Mods, Target};

/// Ctrl+Alt+Q: back to the text mode. Esc is not used for this: it belongs to the program in the window.
const LEAVE_MODS: u8 = Mods::CTRL | Mods::ALT;
/// The Q key: PS/2 scancode set 1 and HID usage.
const Q_PS2: u16 = 0x10;
const Q_USB: u16 = 0x14;

static LEAVE: AtomicBool = AtomicBool::new(false);

fn leave_chord(event: &Event) -> Action {
    match event {
        Event::Key(key) if key.chord(LEAVE_MODS, Q_PS2, Q_USB) => {
            LEAVE.store(true, Ordering::Release);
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
        input::wanted_mouse(true);
        input::set_focus(Target::DESKTOP);
        Input { hook: hook::register(leave_chord) }
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        if let Some(id) = self.hook.take() {
            hook::unregister(id);
        }
        input::wanted_mouse(false);
        input::set_focus(Target::CONSOLE);
        input::close(Target::DESKTOP);
    }
}

impl Desktop<'_> {
    /// Keys go to the program of the terminal window on top, else to the desktop itself.
    pub(super) fn sync_focus(&self) {
        let target = match self.windows.last().map(|w| w.app) {
            Some(App::Terminal(n)) => self.terms.get(n).and_then(|t| t.job).map_or(Target::DESKTOP, Target::job),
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
                    if let Some(c) = key.typed() {
                        self.key(c);
                    }
                }
                Event::Mouse(report) => self.pointer(report),
            }
            self.sync_focus(); // the event may have raised another window
            any = true;
        }
        if LEAVE.swap(false, Ordering::AcqRel) {
            self.quit = true;
            any = true;
        }
        any
    }
}
