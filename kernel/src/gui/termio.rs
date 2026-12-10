//! The terminal windows side of the desktop: their line editing, the commands they start on the worker task and
//! the text the kernel prints for them.

use super::terminal::Terminal;
use super::*;

/// One terminal window's text, the line being typed and what was typed during a command.
pub(super) struct Term {
    pub(super) terminal: Terminal,
    pub(super) line: String, // command being typed
    pub(super) back: usize,  // steps back in the history while browsing it
    pub(super) typed_ahead: VecDeque<char>,
    pub(super) job: Option<u32>, // a program this terminal runs: keys go to it
    tabbed: bool,                // the key before was a Tab: a second one lists the choices
}

impl Term {
    pub(super) fn new() -> Term {
        let (line, typed_ahead) = (String::new(), VecDeque::new());
        Term { terminal: Terminal::new(), line, back: 0, typed_ahead, job: None, tabbed: false }
    }
}

impl Desktop<'_> {
    /// Runs a command line on the worker task.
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
            print!("derp> ");
        } else {
            self.job = Some(task::spawn(job));
            self.running = true;
        }
    }

    /// A terminal that opens runs `terminal.ds` (and `gui.ds` first when the desktop starts) on the worker task, so
    /// the desktop stays alive meanwhile; the prompt follows when it is done. False: nothing to run (or a command
    /// runs), the caller prints the prompt.
    pub(super) fn start_autostart(&mut self, n: usize, gui: bool) -> bool {
        use crate::autostart::{Which, run, wanted};
        let gui = gui && wanted(Which::Gui);
        if self.running || !(gui || wanted(Which::Terminal)) {
            return false;
        }
        if self.out != n {
            self.collect_output();
            self.out = n;
        }
        console::set_origin(n as u8);
        let (files, runtime) = (self.files as usize, self.runtime as *const efi::RuntimeServices as usize);
        self.job = Some(task::spawn(move || {
            // Sound for the same reason as in `start_command`.
            let (files, runtime) = unsafe { (&mut *(files as *mut Files), &*(runtime as *const efi::RuntimeServices)) };
            if gui {
                run(Which::Gui, runtime, files);
            }
            run(Which::Terminal, runtime, files);
        }));
        self.running = true;
        true
    }

    /// The command is done: prompt, new listing, keys typed meanwhile.
    pub(super) fn finish_command(&mut self) {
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

    /// Hands printed text to the terminals: a tag character says which one the rest is for.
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

    /// Moves what the kernel printed into the terminal window.
    pub(super) fn collect_output(&mut self) -> bool {
        let output = console::take_capture();
        self.feed(&output);
        !output.is_empty()
    }

    /// A key for terminal `n`. While a command runs (in any terminal) it is kept for later.
    pub(super) fn type_in_terminal(&mut self, n: usize, c: char) {
        if let Some(id) = self.terms[n].job {
            // normally the keys of a window with a program go to the program directly (sync_focus)
            if c != '\x03' || !process::interrupt(Target::job(id)) {
                input::send_char(Target::job(id), c);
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
        if c == '\t' {
            let window = self.windows.iter().find(|w| w.app == App::Terminal(n));
            let width = window.map_or(80, |w| Terminal::columns(w.content()));
            // Sound: no command runs (checked above), so nothing else uses `files` meanwhile.
            let files = unsafe { &mut *self.files };
            let again = self.terms[n].tabbed;
            shell::complete_tab(&mut self.terms[n].line, again, files, width);
            self.terms[n].tabbed = true;
            return;
        }
        self.terms[n].tabbed = false;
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
                    && crate::session::require(crate::session::Right::Run).is_ok()
                    && words.len() > 1
                    && !crate::script::is_script(&words[1]) // a script runs in the shell, as `run` there does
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
            // Ctrl+C gives up the line
            '\x03' => {
                self.terms[n].line.clear();
                self.terms[n].back = 0;
                print!("^C\nderp> ");
            }
            '\x08' | '\x7F' => console::erase(text::erase_char(&mut self.terms[n].line)),
            c => {
                if text::type_char(&mut self.terms[n].line, c) {
                    console::put(c);
                }
            }
        }
    }

    /// A program opened in the file browser runs in the topmost terminal, as if its path was typed after `run`.
    pub(super) fn launch_program(&mut self) {
        let Some(path) = self.browser.launch.take() else { return };
        // the path is typed as a command line: a name from a foreign disk with a quote or a control character
        // could end the quoted word and add a redirect or a second line, a `$` would be replaced by a variable
        // (the same names Tab completion leaves out)
        if path.chars().any(|c| c == '"' || c == '$' || c.is_control()) {
            self.browser.status =
                alloc::string::String::from("cannot run: the name holds a quote, $ or control character");
            trace::line("gui: launch refused: quote, $ or control character in the name");
            return;
        }
        trace::line(&alloc::format!("gui: launch {path}"));
        let mut terminal =
            self.windows.iter().rev().find_map(|w| if let App::Terminal(n) = w.app { Some(n) } else { None });
        if terminal.is_none() {
            self.open(App::Terminal(0)); // the program needs a terminal to run in
            terminal = Some(0);
        }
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
}
