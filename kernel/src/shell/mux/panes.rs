//! The shells of the panes: each pane is a screen of its own (`console::open_pane`) with a shell thread, like a
//! console. Closing a pane ends its programs, lets its volume go and ends the thread; the slot becomes free when the
//! mux has taken the pane out of its layout.

use super::keys::{self, Cmd};
use crate::console::{self, CONSOLES, PANES};
use crate::files::Files;
use crate::input::{self, Target};
use crate::shell::{execute, line, vt};
use crate::{process, script, session, task, vars};
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// Two bits for every pane slot: its shell runs (bit `at`), the mux has it in a layout (bit `at + LAYOUT`). The slot
/// is free when both are clear, so an ended pane's number is not given out while a layout still names it.
static USED: AtomicU32 = AtomicU32::new(0);
const LAYOUT: usize = 16;
/// The pane's shell is asked to end.
static CLOSING: [AtomicBool; PANES] = [const { AtomicBool::new(false) }; PANES];

fn slot(id: u8) -> Option<usize> {
    (id as usize).checked_sub(CONSOLES).filter(|&at| at < PANES)
}

/// Is the caller the shell of a pane that is asked to end? Its line editor gives up the line then.
pub fn closing() -> bool {
    slot(task::console()).is_some_and(|at| CLOSING[at].load(Ordering::Acquire))
}

/// Is the caller (a shell or a program) in a pane of a mux (not in a desktop terminal, which uses a slot too)?
pub fn in_pane() -> bool {
    slot(task::console()).is_some() && !console::in_terminal()
}

/// Takes a free slot for a screen with a shell (a mux pane or a desktop terminal): both bits are set, the shell
/// clears its own (`shell_ended`) when it ends, the owner the other one (`release`). None if all are used.
pub(in crate::shell) fn claim() -> Option<u8> {
    let at = loop {
        let used = USED.load(Ordering::Acquire);
        let both = |at: usize| 1u32 << at | 1 << (at + LAYOUT);
        let at = (0..PANES).find(|&at| used & both(at) == 0)?;
        if USED.compare_exchange(used, used | both(at), Ordering::AcqRel, Ordering::Acquire).is_ok() {
            break at;
        }
    };
    CLOSING[at].store(false, Ordering::Release);
    Some((CONSOLES + at) as u8)
}

/// The shell of slot `id` has ended: its part of the slot is free.
pub(in crate::shell) fn shell_ended(id: u8) {
    if let Some(at) = slot(id) {
        USED.fetch_and(!(1 << at), Ordering::AcqRel);
    }
}

/// Does the shell of slot `id` still run?
pub(in crate::shell) fn shell_runs(id: u8) -> bool {
    slot(id).is_some_and(|at| USED.load(Ordering::Acquire) & 1 << at != 0)
}

/// Opens a pane of `cols` x `rows` cells for console `host` and starts its shell. None if all slots are used.
pub fn spawn(host: u8, cols: usize, rows: usize) -> Option<u8> {
    vt::runtime()?; // the shell of console 1 runs
    let id = claim()?;
    console::open_pane(id, host, cols, rows);
    task::spawn(move || {
        task::set_console(id);
        session::duress::adopt();
        // the slot may have been used before: nothing of that shell is kept
        vars::forget_mine();
        line::forget_mine();
        script::set_status(0);
        while input::next_char(Target::console(id)).is_some() {}
        let mut files = Files::new();
        while let Some(runtime) = vt::runtime().filter(|_| !closing()) {
            line::prompt();
            let typed = line::read_line(&mut files);
            if closing() || typed.trim() == "exit" {
                break;
            }
            execute(&typed, runtime, &mut files);
        }
        process::end_screen_jobs();
        let _ = files.unmount();
        input::close(Target::console(id));
        console::close_pane(id);
        shell_ended(id);
        keys::push(host, Cmd::Exited(id));
    });
    Some(id)
}

/// Asks the shell of pane `id` to end: its foreground program is stopped, its line editor gives up.
pub fn close(id: u8) {
    let Some(at) = slot(id) else { return };
    CLOSING[at].store(true, Ordering::Release);
    process::kill(Target::console(id));
    process::wake_background();
}

/// The mux took pane `id` out of its layout: once its shell has ended too, the slot is free again.
pub fn release(id: u8) {
    let Some(at) = slot(id) else { return };
    USED.fetch_and(!(1 << (at + LAYOUT)), Ordering::AcqRel);
}
