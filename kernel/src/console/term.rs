//! The screens of the desktop's terminal windows (issue #24, docs/terminals.md). Every terminal window has a slot of
//! its own from the panes' range, so it has its own keys, shell, history, variables and files like a mux pane. Its
//! output is never drawn: it is collected as text (with the colour marks) and the desktop takes it into that window
//! only (`take_terminal_output`), so the output of two terminals cannot mix. The shells: `shell/deskterm.rs`.

use super::pane::HOME;
use super::{CONSOLE, CONSOLES, PANES};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

/// A bit for every pane slot that is a desktop terminal.
static TERMINALS: AtomicU32 = AtomicU32::new(0);

fn bit(vt: u8) -> Option<u32> {
    (vt as usize).checked_sub(CONSOLES).filter(|&at| at < PANES).map(|at| 1 << at)
}

/// Is `vt` the screen of a desktop terminal window?
pub fn is_terminal(vt: u8) -> bool {
    bit(vt).is_some_and(|b| TERMINALS.load(Ordering::Relaxed) & b != 0)
}

/// Is the caller (a shell or a program) in a desktop terminal window?
pub fn in_terminal() -> bool {
    is_terminal(crate::task::console())
}

/// Makes slot `id` the screen of a desktop terminal of console `home` with `cols` x `rows` cells. It has no picture:
/// what is printed there is collected for the desktop.
pub fn open_terminal(id: u8, home: u8, cols: usize, rows: usize) {
    let Some(b) = bit(id) else { return };
    if home as usize >= CONSOLES {
        return;
    }
    HOME[id as usize - CONSOLES].store(home, Ordering::Relaxed);
    TERMINALS.fetch_or(b, Ordering::AcqRel);
    let mut c = CONSOLE.lock();
    let mut screen = c.fresh();
    screen.size = (cols.max(1) * 8, rows.max(1) * 16);
    screen.collect();
    c.vts[id as usize] = Some(screen);
}

/// The terminal window got another size: what `cols`, `rows` and a program's window size say from now on.
pub fn resize_terminal(id: u8, cols: usize, rows: usize) {
    if !is_terminal(id) {
        return;
    }
    if let Some(screen) = CONSOLE.lock().vts[id as usize].as_mut() {
        screen.size = (cols.max(1) * 8, rows.max(1) * 16);
    }
}

/// What the terminal `id` printed since the last call (empty when it is not open).
pub fn take_terminal_output(id: u8) -> Vec<char> {
    if !is_terminal(id) {
        return Vec::new();
    }
    CONSOLE.lock().vts[id as usize].as_mut().map(|screen| screen.take_capture()).unwrap_or_default()
}

/// The slot is no desktop terminal any more (its screen was closed).
pub(super) fn forget(id: u8) {
    if let Some(b) = bit(id) {
        TERMINALS.fetch_and(!b, Ordering::AcqRel);
    }
}
