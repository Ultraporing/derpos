//! The terminal windows side of the desktop: the keys typed into them, the text they show. Every terminal window
//! has a screen and a shell of its own (`slots.rs`, `shell/deskterm.rs`): its keys go to that shell, which edits
//! the line and runs the commands, and what that screen prints is shown in that window only. The desktop's own
//! worker runs `gui.ds` and the power commands; what the desktop's console prints goes to the terminal in use.

use super::terminal::Terminal;
use super::*;
use crate::i18n::{Phrase, T};

/// One terminal window's text, its screen and a program the file explorer started in it.
pub(super) struct Term {
    pub(super) terminal: Terminal,
    /// Its screen with its own shell (None: not started, or ended).
    pub(super) slot: Option<u8>,
    /// A program started from the file explorer: keys go to it.
    pub(super) job: Option<u32>,
    /// The size its screen was given (columns, rows).
    pub(super) size: (usize, usize),
}

impl Term {
    pub(super) fn new() -> Term {
        Term { terminal: Terminal::new(), slot: None, job: None, size: (0, 0) }
    }
}

/// The most characters one paste types into a terminal.
const PASTE: usize = 4096;
const SPARE: usize = 32;

/// A paste on its way into a terminal, and what its keys' target was like when it started.
pub(super) struct Paste {
    terminal: usize,
    target: Target,
    foreground: Option<usize>,
    flushes: u64,
    text: alloc::collections::VecDeque<char>,
}

impl Desktop<'_> {
    /// Runs a command line of the desktop itself on the worker task (`reboot` and `shutdown` on the desktop's CPU).
    pub(super) fn start_command(&mut self, line: String) {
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
        } else {
            self.job = Some(task::spawn(job));
            self.running = true;
        }
    }

    /// `gui.ds` runs on the worker task with the desktop's files when the desktop starts; the terminals start
    /// their shells (and `terminal.ds`) when it is done.
    pub(super) fn start_autostart(&mut self) {
        use crate::autostart::{Which, run, wanted};
        if self.running || !wanted(Which::Gui) {
            return;
        }
        console::set_origin(0);
        let (files, runtime) = (self.files as usize, self.runtime as *const efi::RuntimeServices as usize);
        self.job = Some(task::spawn(move || {
            // Sound for the same reason as in `start_command`.
            let (files, runtime) = unsafe { (&mut *(files as *mut Files), &*(runtime as *const efi::RuntimeServices)) };
            run(Which::Gui, runtime, files);
        }));
        self.running = true;
    }

    /// The desktop's command is done: the new listing.
    pub(super) fn finish_command(&mut self) {
        self.running = false;
        self.job = None;
        self.collect_output();
        if self.windows.iter().any(|w| w.app == App::Files) {
            self.refresh_browser();
        }
    }

    /// Hands what the desktop's console printed to the terminals: a tag character says which one the rest is for.
    pub(super) fn feed(&mut self, text: &[char]) {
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

    /// Moves what was printed into the terminal windows: the desktop's own output and every terminal's screen.
    pub(super) fn collect_output(&mut self) -> bool {
        let output = console::take_capture();
        self.feed(&output);
        let mut any = !output.is_empty();
        for term in self.terms.iter_mut() {
            let Some(id) = term.slot else { continue };
            let text = console::take_terminal_output(id);
            any |= !text.is_empty();
            // a screen of its own: no tags are needed (and none is taken from it)
            text.into_iter().filter(|&c| (c as u32).wrapping_sub(console::TAG_BASE) >= 256).for_each(|c| {
                term.terminal.feed(c);
            });
        }
        any
    }

    /// A key for terminal `n`: to the program the explorer started there, else to the terminal's shell.
    pub(super) fn type_in_terminal(&mut self, n: usize, c: char) {
        self.out = n;
        if c == '\x03' {
            self.pasting = None;
        }
        if let Some(id) = self.terms[n].job {
            // normally the keys of a window with a program go to the program directly (sync_focus)
            if c != '\x03' || !process::interrupt(Target::job(id)) {
                input::send_char(Target::job(id), c);
            }
            return;
        }
        let Some(slot) = self.terms[n].slot else { return };
        let target = Target::console(slot);
        // Ctrl+C as the input hooks do it for a text console: the program, else the script, else the line editor
        if c == '\x03' {
            if process::interrupt(target) {
                return;
            }
            if crate::script::running_on(slot) {
                crate::script::request_interrupt_on(slot);
                return;
            }
        }
        input::send_char(target, c);
    }

    /// Starts to type the clipboard's text (Ctrl+Shift+V, Shift+Insert) into terminal `n`.
    pub(super) fn paste_into_terminal(&mut self, n: usize) {
        let Some(text) = crate::clipboard::get() else { return };
        let typed = text.chars().filter(|&c| c == '\n' || c == '\t' || !c.is_control()).take(PASTE);
        let text = typed.collect();
        let Some(target) = self.terminal_target(n) else { return };
        let (foreground, flushes) = (process::foreground(target), input::flushes(target));
        self.pasting = Some(Paste { terminal: n, target, foreground, flushes, text });
    }

    fn terminal_target(&self, n: usize) -> Option<Target> {
        match self.terms.get(n)? {
            Term { job: Some(id), .. } => Some(Target::job(*id)),
            Term { slot, .. } => slot.map(Target::console),
        }
    }

    /// Types on what is pasted, as far as the queue of keys has room: none of it is pushed out.
    pub(super) fn feed_paste(&mut self) {
        let Some(mut paste) = self.pasting.take() else { return };
        let (n, target) = (paste.terminal, paste.target);
        // dropped, as a terminal flushes its input, after an interrupt and when the program it was for is gone or
        // another: what is left of it must not run in the shell
        let foreground = process::foreground(target);
        if self.terminal_target(n) != Some(target)
            || input::flushes(target) != paste.flushes
            || paste.foreground.is_some() && foreground != paste.foreground
        {
            return;
        }
        paste.foreground = foreground;
        // some room stays for what is typed meanwhile
        let Some(room) = input::room(target) else { return };
        for _ in 0..room.saturating_sub(SPARE) {
            let Some(c) = paste.text.pop_front() else { return };
            self.type_in_terminal(n, c);
        }
        if !paste.text.is_empty() {
            self.pasting = Some(paste);
        }
    }

    /// A program opened in the file browser runs in the topmost terminal window, on a thread of its own; its file
    /// requests are served with the desktop's files (the explorer's volume), its output goes to that window.
    pub(super) fn launch_program(&mut self) {
        let Some(path) = self.browser.launch.take() else { return };
        let run_as = self.browser.launch_as.take();
        if path.chars().any(char::is_control) {
            self.browser.status = Phrase::new(T::RunControlName);
            trace::line("gui: launch refused: control character in the name");
            return;
        }
        if let Err(e) = crate::session::require(crate::session::Right::Run) {
            self.browser.status = Phrase::with(T::RunError, &[&alloc::format!("{e}")]);
            return;
        }
        trace::line(&alloc::format!("gui: launch {path}"));
        let mut terminal =
            self.windows.iter().rev().find_map(|w| if let App::Terminal(n) = w.app { Some(n) } else { None });
        if terminal.is_none() {
            self.open(App::Terminal(0)); // the program needs a terminal to run in
            terminal = Some(0);
        }
        let Some(n) = terminal else { return };
        let batch = path.to_ascii_lowercase().ends_with(".bat") || path.to_ascii_lowercase().ends_with(".cmd");
        if crate::script::is_script(&path) || batch {
            // a script runs on the desktop's worker with the explorer's files, its output goes to the terminal;
            // it is run as the line `run "path"`: a quote or `$` in a name from a foreign disk could end the quoted
            // word or be replaced by a variable
            if path.contains(['"', '$']) || self.running {
                self.browser.status = Phrase::new(T::RunQuote);
                return;
            }
            self.out = n;
            console::set_origin(n as u8);
            self.start_command(alloc::format!("run \"{path}\""));
            return;
        }
        if self.terms[n].job.is_some() {
            self.browser.status = Phrase::new(T::RunBusy);
            return;
        }
        // the desktop's console asks for the files: the desktop serves them (`serve_background`)
        match process::start_interactive(alloc::vec![path], n as u8) {
            Ok(id) => {
                if let Some(user) = &run_as {
                    crate::files::installs::run_as_start(id, user);
                }
                self.terms[n].job = Some(id);
            }
            Err(e) => console::print_for(n as u8, &alloc::format!("error: {e}\n")),
        }
    }

    /// Programs the explorer started that have ended: their last words, and a new prompt of the terminal's shell.
    pub(super) fn finish_programs(&mut self) {
        for (terminal, id, text) in process::take_finished() {
            crate::files::installs::run_as_end(id);
            console::print_for(terminal, &text);
            if let Some(term) = self.terms.get_mut(terminal as usize) {
                term.job = None;
                if let Some(slot) = term.slot {
                    input::send_char(Target::console(slot), '\r');
                }
            }
        }
    }
}
