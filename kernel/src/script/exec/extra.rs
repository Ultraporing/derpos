//! Parts of the engine that go beyond running one line: `$(command)`, `case`, `local`, here-documents, `trap` and
//! `set -e` / `set -u`.

use super::{DEPTH, Flow, LIMIT, MAX_STEPS, Run, STEPS};
use crate::files::Files;
use crate::script::here::{self, Here};
use crate::script::parse::Clause;
use crate::script::{self, interrupt, pattern};
use crate::{console, efi, println};
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::Ordering;

/// `$( )` inside each other, and what one may give back (it becomes part of one command line).
const MAX_SUBSTITUTION_DEPTH: u32 = 4;
const MAX_SUBSTITUTION_TEXT: usize = 4096;
/// Most variables one function call may make local.
const MAX_LOCALS: usize = 16;
/// A trap is one command line.
const MAX_TRAP: usize = 1000;

impl Run<'_> {
    /// `expand` for a text that is no command line: `$@` and `${A[@]}` are joined with spaces.
    pub(super) fn expand_text(&mut self, text: &str) -> Result<String, String> {
        crate::vars::expand_text(text, &mut |inner| self.substitute(inner))
    }

    /// Replaces the variables, `$(( ))` and `$(command)` of a script line; the elements of `$@` and `${A[@]}` stay
    /// separate words.
    pub(super) fn expand(&mut self, text: &str) -> Result<String, String> {
        crate::vars::expand_with(text, &mut |inner| self.substitute(inner))
    }

    /// The output of a command for `$(command)`: the line's end characters are cut, line breaks become spaces.
    fn substitute(&mut self, inner: &str) -> Result<String, String> {
        if self.substitutions >= MAX_SUBSTITUTION_DEPTH {
            return Err(String::from("command substitution: nested too deeply"));
        }
        self.substitutions += 1;
        let line = self.expand(inner);
        self.substitutions -= 1;
        let line = line?;
        if self.capturing {
            return Err(String::from("command substitution: not inside the command of another one"));
        }
        if let Some(Flow::Failed(_)) = self.step() {
            return Err(String::new()); // the step message is out already
        }
        self.capturing = true;
        console::redirect_start();
        let flow = self.dispatch(&line);
        let text = console::redirect_end();
        self.capturing = false;
        if let Flow::Failed(_) | Flow::Exit(_) = flow {
            return Err(String::new());
        }
        let text = text.trim_end_matches(['\n', '\r']).replace(['\n', '\r'], " ");
        // the text lands in a command line: it must not be able to start a pipe, a redirection or a quote
        if text.contains(['|', '>', '\'', '"']) {
            return Err(String::from("command substitution: the output has | > ' or \" in it"));
        }
        Ok(String::from(crate::vars::cut(&text, MAX_SUBSTITUTION_TEXT)))
    }

    /// `case`: the body of the first clause one of whose patterns matches the word.
    pub(super) fn case(&mut self, line: usize, word: &str, clauses: &[Clause]) -> Flow {
        if let Some(stop) = self.step() {
            return stop;
        }
        let word = match self.expand(word) {
            Ok(word) => word,
            Err(error) => return self.expansion_failed(line, &error),
        };
        let word = crate::pipe::words(&word).join(" ");
        for clause in clauses {
            let patterns = match self.expand_text(&clause.patterns) {
                Ok(patterns) => patterns,
                Err(error) => return self.expansion_failed(line, &error),
            };
            if patterns.split('|').any(|p| pattern::matches(p.trim().trim_matches(['"', '\'']), &word)) {
                return self.block(&clause.body);
            }
        }
        super::set_status(0);
        Flow::Done
    }

    pub(super) fn expansion_failed(&self, line: usize, error: &str) -> Flow {
        if !error.is_empty() {
            println!("{}: line {line}: {error}", self.name);
        }
        Flow::Failed(1)
    }

    /// `local NAME[=value]...`: the variable gets back its old value when the function returns.
    pub(super) fn local(&mut self, args: &str) {
        let Some(frame) = self.locals.last_mut() else {
            println!("local: only inside a function");
            return crate::script::fail();
        };
        for word in crate::pipe::words(args) {
            let (name, value) = word.split_once('=').map_or((word.as_str(), None), |(n, v)| (n, Some(v)));
            let valid = !name.is_empty()
                && name.len() <= 64
                && name.chars().all(|c| c.is_alphanumeric() || c == '_')
                && !name.starts_with(|c: char| c.is_ascii_digit());
            if !valid || frame.len() >= MAX_LOCALS {
                println!("local: a name has letters, digits and _ (at most {MAX_LOCALS} per call)");
                return crate::script::fail();
            }
            if !frame.iter().any(|(n, _)| n == name) {
                frame.push((String::from(name), crate::vars::variable_get(name)));
            }
            match value {
                Some(v) => crate::vars::variable_set(name, v),
                None => crate::vars::variable_unset(name),
            }
        }
    }

    pub(super) fn restore_locals(frame: Vec<(String, Option<String>)>) {
        for (name, old) in frame.into_iter().rev() {
            match old {
                Some(v) => crate::vars::variable_set(&name, &v),
                None => crate::vars::variable_unset(&name),
            }
        }
    }

    /// A command with a here-document or here-string as its input.
    pub(super) fn run_here(&mut self, line: &str, here: &Here) -> Flow {
        let body = if here.expand {
            // a quote in the text is a plain character: hide it from the expansion, which keeps 'single quotes' literal
            match self.expand_text(&here.text.replace('\'', "\u{E000}")) {
                Ok(text) => text.replace('\u{E000}', "'"),
                Err(error) => {
                    if !error.is_empty() {
                        println!("{error}");
                    }
                    super::set_status(1);
                    return Flow::Done;
                }
            }
        } else {
            here.text.clone()
        };
        self.err_told = false; // a `$(...)` in the text may have set it
        crate::shell::execute_with_input(line, crate::vars::cut(&body, here::MAX_BODY), self.runtime, self.files);
        Flow::Done
    }

    /// `set -e`, `set +e`, `set -u`, `set +u`.
    pub(super) fn option(&mut self, flag: &str) {
        match flag {
            "-e" | "+e" => self.errexit = flag == "-e",
            _ => {
                crate::vars::set_nounset(flag == "-u");
            }
        }
    }

    /// `trap 'command' EXIT|ERR`, `trap - EXIT|ERR`, `trap` (lists them). There are no signals to catch.
    pub(super) fn trap(&mut self, args: &str) {
        let words = crate::pipe::words(args);
        if words.is_empty() {
            for (name, trap) in [("EXIT", &self.exit_trap), ("ERR", &self.err_trap)] {
                if let Some(command) = trap {
                    println!("trap '{command}' {name}");
                }
            }
            return;
        }
        let command = words[0].trim();
        let (clear, events) = (command == "-", &words[1..]);
        let valid = !events.is_empty() && command.len() <= MAX_TRAP;
        let known = events.iter().all(|e| matches!(e.to_ascii_uppercase().as_str(), "EXIT" | "0" | "ERR"));
        if !valid || !known {
            println!(
                "usage: trap 'command' EXIT|ERR   or   trap - EXIT|ERR (no signals; one line of at most {MAX_TRAP})"
            );
            return crate::script::fail();
        }
        for event in events {
            let slot = if event.eq_ignore_ascii_case("ERR") { &mut self.err_trap } else { &mut self.exit_trap };
            *slot = (!clear).then(|| String::from(command));
        }
    }

    /// Runs the ERR trap (`err`) or the EXIT trap; the status of the command that ran before stays.
    pub(super) fn run_trap(&mut self, err: bool) -> Option<Flow> {
        let line = if err { self.err_trap.clone() } else { self.exit_trap.take() }?;
        if self.in_trap {
            return None;
        }
        let status = super::status();
        self.in_trap = true;
        let flow = match self.expand(&line) {
            Ok(line) => Some(self.dispatch(&line)),
            Err(_) => None,
        };
        self.in_trap = false;
        super::set_status(status);
        flow
    }

    /// The script ends with `code`: the EXIT trap runs first (its own `exit N` changes the code).
    pub(super) fn finish(&mut self, code: i32) -> i32 {
        super::set_status(code);
        match self.run_trap(false) {
            Some(Flow::Exit(code)) => code,
            _ => code,
        }
    }
}

/// Replaces the variables and every `$(command)` of a line typed at the prompt. The commands run like those of a
/// script: with its step limit, and Ctrl+C ends them.
pub fn expand_typed(line: &str, runtime: &efi::RuntimeServices, files: &mut Files) -> Result<String, String> {
    interruptible(|| {
        let vt = script::vt();
        if DEPTH[vt].load(Ordering::Relaxed) == 1 {
            // not inside a script: that one's budget goes on
            STEPS[vt].store(0, Ordering::Relaxed);
            LIMIT[vt].store(MAX_STEPS, Ordering::Relaxed);
        }
        let mut run = Run::new("shell", Vec::new(), false, runtime, files);
        let nounset = crate::vars::nounset();
        let text = run.expand(line);
        run.finish(super::status()); // the EXIT trap a `$( )` set
        crate::vars::set_nounset(nounset);
        text
    })
}

/// Runs `work` as if a script ran, so that Ctrl+C sets `interrupted()` (which `work` has to look at).
pub fn interruptible<T>(work: impl FnOnce() -> T) -> T {
    let vt = script::vt();
    if DEPTH[vt].fetch_add(1, Ordering::Relaxed) == 0 {
        interrupt::clear();
    }
    let result = work();
    if DEPTH[vt].fetch_sub(1, Ordering::Relaxed) == 1 {
        interrupt::clear();
    }
    result
}
