//! The screens and shells of the terminal windows (issue #24, docs/terminals.md). A shell starts when its window
//! opens (and again after a login), and ends when the window closes, at a logout, before the desktop ends and
//! before a restart or shutdown: it ends its programs and writes back and lets go of its volumes first. A slot is
//! given out again only after its shell has ended.

use super::termio::Term;
use super::*;
use crate::shell::deskterm::{self, MAX_TERMINALS};

impl Desktop<'_> {
    pub(super) fn is_open(&self, app: App) -> bool {
        self.windows.iter().chain(&self.hidden).any(|w| w.app == app)
    }

    /// Columns and rows of terminal window `n`.
    fn terminal_size(&self, n: usize) -> (usize, usize) {
        let window = self.windows.iter().chain(&self.hidden).find(|w| w.app == App::Terminal(n));
        window.map_or((80, 24), |w| super::terminal::Terminal::cells(w.content()))
    }

    /// Start menu "New terminal": the first terminal window that is not open.
    pub(super) fn new_terminal(&mut self) {
        let free = (0..MAX_TERMINALS).find(|&n| !self.is_open(App::Terminal(n)) && self.terms[n].slot.is_none());
        let Some(n) = free else {
            trace::line("gui: terminal refused: all windows open");
            let text = alloc::format!("All {MAX_TERMINALS} terminal windows are open. Close one first.");
            return self.notify("Terminals", &text);
        };
        self.open(App::Terminal(n));
        self.start_terminals();
    }

    /// Starts the shells of open terminal windows that have none. Not while the desktop's worker runs (`gui.ds`
    /// comes before `terminal.ds`), behind the login screen, or while the desktop ends or the machine restarts.
    pub(super) fn start_terminals(&mut self) {
        if self.running || self.login.is_some() || self.quit || self.power.is_some() {
            return;
        }
        for n in 0..self.terms.len() {
            if self.terms[n].slot.is_some() || !self.is_open(App::Terminal(n)) {
                continue;
            }
            let size = self.terminal_size(n);
            // SAFETY: no command of the desktop runs (`running` is false), so nothing else uses `files`
            let volume = unsafe { &*self.files }.mounted_volume().map(|(name, _)| String::from(name));
            let start = deskterm::Start { home: task::console(), cols: size.0, rows: size.1, volume };
            match deskterm::open(start) {
                Ok(id) => {
                    (self.terms[n].slot, self.terms[n].size) = (Some(id), size);
                    trace::line(&alloc::format!("gui: terminal {} opened", n + 1));
                }
                Err(e) => {
                    self.windows.retain(|w| w.app != App::Terminal(n));
                    self.hidden.retain(|w| w.app != App::Terminal(n));
                    trace::line(&alloc::format!("gui: terminal refused: {e}"));
                    let text = alloc::format!("No terminal can open: {e}. Close a terminal window or a mux pane.");
                    self.notify("Terminals", &text);
                }
            }
        }
    }

    /// Terminal window `n` closes: its shell is asked to end, the window forgets its text.
    pub(super) fn close_terminal(&mut self, n: usize) {
        self.windows.retain(|w| w.app != App::Terminal(n));
        self.hidden.retain(|w| w.app != App::Terminal(n));
        let term = core::mem::replace(&mut self.terms[n], Term::new());
        if let Some(id) = term.job {
            process::kill(Target::job(id));
        }
        if let Some(id) = term.slot {
            deskterm::close(id);
            self.closing.push(id);
            trace::line(&alloc::format!("gui: terminal {} closed", n + 1));
        }
    }

    /// Every shell is asked to end (logout, leaving the desktop, restart); the windows stay and start new shells
    /// later if they are still open.
    pub(super) fn end_terminals(&mut self) {
        for term in self.terms.iter_mut() {
            if let Some(id) = term.slot.take() {
                deskterm::close(id);
                self.closing.push(id);
            }
            if let Some(id) = term.job.take() {
                process::kill(Target::job(id));
            }
            term.terminal = super::terminal::Terminal::new();
        }
    }

    /// Every round: shells that ended free their slots, a shell that ended by itself (`exit`) closes its window,
    /// a window of another size tells its screen, a restart asked for in a terminal starts.
    pub(super) fn poll_terminals(&mut self) {
        self.closing.retain(|&id| {
            let runs = deskterm::runs(id);
            if !runs {
                deskterm::release(id);
            }
            runs
        });
        for n in 0..self.terms.len() {
            let Some(id) = self.terms[n].slot else { continue };
            if !deskterm::runs(id) {
                self.terms[n].slot = None;
                deskterm::release(id);
                trace::line(&alloc::format!("gui: terminal {} ended", n + 1));
                self.close_terminal(n);
                continue;
            }
            let size = self.terminal_size(n);
            if size != self.terms[n].size {
                self.terms[n].size = size;
                console::resize_terminal(id, size.0, size.1);
            }
        }
        if let Some(command) = deskterm::take_power() {
            self.power(command);
        }
        if self.quit {
            self.end_terminals();
        }
        if let Some(command) = self.power.filter(|_| self.closing.is_empty() && !self.running) {
            self.power = None;
            self.power_now(command);
        }
        self.start_terminals();
    }
}
