//! Runs a parsed script. One step budget is shared by nested scripts and reset only when the outermost one
//! starts, so no script can keep the shell busy forever.

mod extra;

pub use extra::{expand_typed, interruptible};

use super::parse::{self, Command, Node};
use super::{interrupt, set_status, status};
use crate::console::SLOTS;
use crate::files::Files;
use crate::vars::{restore_parameters, swap_parameters};
use crate::{efi, println, shell};
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// Most steps (commands, conditions, loop rounds) one run may execute.
pub const MAX_STEPS: u64 = 1_000_000;
const MAX_NESTING: u32 = 8;
const MAX_REPEAT: u64 = 1_000_000;
const MAX_FILE: usize = 256 * 1024;
/// Most function calls inside each other (each one is a few frames of kernel stack).
const MAX_CALLS: u32 = 32;

// per console: scripts on two consoles run side by side
static DEPTH: [AtomicU32; SLOTS] = [const { AtomicU32::new(0) }; SLOTS];
static STEPS: [AtomicU64; SLOTS] = [const { AtomicU64::new(0) }; SLOTS];
static LIMIT: [AtomicU64; SLOTS] = [const { AtomicU64::new(MAX_STEPS) }; SLOTS];

#[derive(Clone, Copy)]
pub struct Options {
    /// Show every command before it runs (`@` in front of a line hides it).
    pub echo: bool,
    /// Step limit for this run (at most `MAX_STEPS`); only used by the outermost script.
    pub limit: u64,
    /// The command word in error messages: `ds` or `source`.
    pub label: &'static str,
}

impl Default for Options {
    fn default() -> Options {
        Options { echo: true, limit: MAX_STEPS, label: "ds" }
    }
}

enum Flow {
    Done,
    Exit(i32),
    Failed(i32),
    /// `return`: ends the function (outside one: the script).
    Return(i32),
    /// `break` / `continue`: the parser only lets them stand inside a loop.
    Break,
    Continue,
}

struct Run<'a> {
    name: &'a str,
    /// The script's functions, by name.
    functions: Vec<(&'a str, &'a [Node])>,
    calls: u32,
    /// The variables `local` saved, one list per running function call.
    locals: Vec<Vec<(String, Option<String>)>>,
    /// `$( )` being worked out inside each other, and whether one is collecting output right now.
    substitutions: u32,
    capturing: bool,
    echo: bool,
    /// `set -e` (the default): a failing command ends the script; `set +e` lets it go on.
    errexit: bool,
    /// The commands of `trap ... EXIT` and `trap ... ERR`, and whether one of them is running.
    exit_trap: Option<String>,
    err_trap: Option<String>,
    in_trap: bool,
    /// The ERR trap ran for the last command: a function that ends with it is not a second failure.
    err_told: bool,
    runtime: &'a efi::RuntimeServices,
    files: &'a mut Files,
}

impl<'a> Run<'a> {
    fn new(
        name: &'a str,
        functions: Vec<(&'a str, &'a [Node])>,
        echo: bool,
        runtime: &'a efi::RuntimeServices,
        files: &'a mut Files,
    ) -> Run<'a> {
        Run {
            name,
            functions,
            calls: 0,
            locals: Vec::new(),
            substitutions: 0,
            capturing: false,
            echo,
            errexit: true,
            exit_trap: None,
            err_trap: None,
            in_trap: false,
            err_told: false,
            runtime,
            files,
        }
    }

    /// Counts one step; `Some` when the script has to stop.
    fn step(&self) -> Option<Flow> {
        if interrupt::interrupted() {
            println!("{}: interrupted", self.name);
            return Some(Flow::Failed(130));
        }
        let steps = STEPS[super::vt()].fetch_add(1, Ordering::Relaxed) + 1;
        if steps > LIMIT[super::vt()].load(Ordering::Relaxed) {
            println!("{}: stopped after {} steps (limit)", self.name, LIMIT[super::vt()].load(Ordering::Relaxed));
            return Some(Flow::Failed(124));
        }
        None
    }

    /// Runs a command line; its status is in `status()` afterwards.
    fn execute(&mut self, command: &Command) -> Flow {
        self.err_told = false;
        if command.here.is_none()
            && let Some(result) = crate::vars::arithmetic_line(&command.text)
        {
            // `$(( X++ ))` alone on a line: nothing is run, only an error is a failure
            if self.echo && !command.quiet {
                println!("> {}", command.text);
            }
            set_status(result.is_err() as i32);
            if let Err(error) = result {
                println!("{error}");
            }
            return Flow::Done;
        }
        let line = match self.expand(&command.text) {
            Ok(line) => line,
            Err(error) => {
                if !error.is_empty() {
                    println!("{error}");
                }
                set_status(1);
                return Flow::Done;
            }
        };
        if self.echo && !command.quiet {
            println!("> {line}");
        }
        match &command.here {
            Some(here) => self.run_here(&line, here),
            None => self.dispatch(&line),
        }
    }

    /// Runs the condition of an `if` or `while`; `$(( ))` alone is true if it is not 0.
    fn condition(&mut self, command: &Command) -> Flow {
        let Some(result) = crate::vars::arithmetic_line(&command.text) else { return self.execute(command) };
        match result {
            Ok(value) => {
                if self.echo && !command.quiet {
                    println!("> {}", command.text);
                }
                set_status((value == 0) as i32);
                Flow::Done
            }
            Err(error) => self.expansion_failed(command.line, &error),
        }
    }

    /// Runs a line whose variables are replaced: a script word (`exit`, `return`, a function) or a shell command.
    fn dispatch(&mut self, line: &str) -> Flow {
        self.err_told = false; // a `$(...)` in the line may have set it
        let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
        let option = word == "set" && matches!(rest.trim(), "-e" | "+e" | "-u" | "+u");
        if option || matches!(word, "local" | "trap" | "trace" | "shift") {
            set_status(0); // these succeed unless they say otherwise: no failure of the command before is theirs
        }
        match word {
            "exit" => {
                let code = rest.trim();
                return Flow::Exit(if code.is_empty() { 0 } else { code.parse().unwrap_or(2) });
            }
            "return" => {
                let code = rest.trim();
                return Flow::Return(if code.is_empty() { status() } else { code.parse().unwrap_or(2) });
            }
            name if self.functions.iter().any(|(n, _)| *n == name) => {
                let body = self.functions.iter().find(|(n, _)| *n == name).map(|f| f.1).unwrap_or(&[]);
                return self.call(name, body, crate::pipe::words(rest));
            }
            "break" if rest.trim().is_empty() => return Flow::Break,
            "continue" if rest.trim().is_empty() => return Flow::Continue,
            "local" => self.local(rest),
            "trap" => self.trap(rest),
            "shift" => {
                if !crate::vars::shift(rest) {
                    println!("shift: there are not that many arguments");
                    super::fail();
                }
            }
            "set" if option => self.option(rest.trim()),
            "trace" => match rest.trim() {
                "on" => self.echo = true,
                "off" => self.echo = false,
                _ => {
                    println!("usage: trace on|off");
                    super::fail();
                }
            },
            _ => shell::execute_expanded(line, self.runtime, self.files),
        }
        Flow::Done
    }

    /// Runs a function's body with its own `$0`..`$9` and `$#`; its status is the `return` code, else the last
    /// command's.
    fn call(&mut self, name: &str, body: &[Node], args: Vec<String>) -> Flow {
        if self.calls >= MAX_CALLS {
            println!("{}: functions nested more than {MAX_CALLS} deep", self.name);
            return Flow::Failed(2);
        }
        let saved = match swap_parameters(name, &args) {
            Ok(saved) => saved,
            Err(error) => {
                println!("{}: {name}: {error}", self.name);
                return Flow::Failed(2);
            }
        };
        self.calls += 1;
        self.locals.push(Vec::new());
        let flow = self.block(body);
        if let Some(frame) = self.locals.pop() {
            Self::restore_locals(frame);
        }
        self.calls -= 1;
        restore_parameters(saved);
        match flow {
            Flow::Done => Flow::Done,
            Flow::Return(code) => {
                set_status(code);
                Flow::Done
            }
            Flow::Break | Flow::Continue => Flow::Done, // not reachable: the parser refuses them outside a loop
            other => other,
        }
    }

    fn command(&mut self, command: &Command) -> Flow {
        if let Some(stop) = self.step() {
            return stop;
        }
        match self.execute(command) {
            Flow::Done if status() != 0 => {
                let code = status();
                if command.ignore {
                    return Flow::Done;
                }
                // the ERR trap runs with `set +e` too; its own `exit N` ends the script
                if !self.err_told {
                    let trap = self.run_trap(true);
                    self.err_told = true;
                    if let Some(Flow::Exit(exit)) = trap {
                        return Flow::Exit(exit);
                    }
                }
                if !self.errexit {
                    set_status(code);
                    return Flow::Done;
                }
                println!("{}: line {} failed (status {code})", self.name, command.line);
                Flow::Failed(code)
            }
            other => other,
        }
    }

    fn block(&mut self, nodes: &[Node]) -> Flow {
        for node in nodes {
            let flow = match node {
                Node::Command(command) => self.command(command),
                Node::If { branches, otherwise } => self.branch(branches, otherwise),
                Node::Case { line, word, clauses } => self.case(*line, word, clauses),
                Node::Repeat { head, body } => self.repeat(head, body),
                Node::While { condition, body } => self.while_loop(condition, body),
                Node::For { line, variable, items, body } => self.for_loop(*line, variable, items, body),
                Node::Function { .. } => Flow::Done, // known from the start
            };
            if !matches!(flow, Flow::Done) {
                return flow;
            }
        }
        Flow::Done
    }

    fn branch(&mut self, branches: &[(Command, Vec<Node>)], otherwise: &[Node]) -> Flow {
        for (condition, body) in branches {
            if let Some(stop) = self.step() {
                return stop;
            }
            match self.condition(condition) {
                Flow::Done => {}
                other => return other,
            }
            if status() == 0 {
                return self.block(body);
            }
        }
        self.block(otherwise)
    }

    fn repeat(&mut self, head: &Command, body: &[Node]) -> Flow {
        let line = match self.expand_text(&head.text) {
            Ok(line) => line,
            Err(error) => return self.expansion_failed(head.line, &error),
        };
        let mut words = line.split_whitespace();
        let count = words.next().and_then(|w| w.parse::<u64>().ok());
        let Some(count) = count.filter(|&n| n <= MAX_REPEAT) else {
            println!("{}: line {}: repeat needs a number up to {MAX_REPEAT}", self.name, head.line);
            return Flow::Failed(2);
        };
        let variable = words.next().filter(|v| v.chars().all(|c| c.is_alphanumeric() || c == '_'));
        for round in 1..=count {
            if let Some(stop) = self.step() {
                return stop;
            }
            if let Some(name) = variable {
                crate::vars::variable_set(name, &alloc::format!("{round}"));
            }
            match self.block(body) {
                Flow::Done | Flow::Continue => {}
                Flow::Break => break,
                other => return other,
            }
        }
        Flow::Done
    }

    /// `while`: the condition is one step per round, so a loop that never ends meets the step limit.
    fn while_loop(&mut self, condition: &Command, body: &[Node]) -> Flow {
        loop {
            if let Some(stop) = self.step() {
                return stop;
            }
            match self.condition(condition) {
                Flow::Done => {}
                other => return other,
            }
            if status() != 0 {
                set_status(0);
                return Flow::Done;
            }
            match self.block(body) {
                Flow::Done | Flow::Continue => {}
                Flow::Break => return Flow::Done,
                other => return other,
            }
        }
    }

    fn for_loop(&mut self, line: usize, variable: &str, items: &str, body: &[Node]) -> Flow {
        let items = match self.expand(items) {
            Ok(items) => items,
            Err(error) => return self.expansion_failed(line, &error),
        };
        for item in crate::pipe::words(&items) {
            if let Some(stop) = self.step() {
                return stop;
            }
            crate::vars::variable_set(variable, &item);
            match self.block(body) {
                Flow::Done | Flow::Continue => {}
                Flow::Break => break,
                other => return other,
            }
        }
        Flow::Done
    }
}

fn run_tree(
    name: &str,
    tree: &[Node],
    args: &[String],
    options: Options,
    runtime: &efi::RuntimeServices,
    files: &mut Files,
) -> i32 {
    let saved = match swap_parameters(name, args) {
        Ok(saved) => saved,
        Err(error) => {
            println!("{name}: {error}");
            return 2;
        }
    };
    let functions = tree
        .iter()
        .filter_map(|node| match node {
            Node::Function { name, body } => Some((name.as_str(), body.as_slice())),
            _ => None,
        })
        .collect();
    let mut run = Run::new(name, functions, options.echo, runtime, files);
    let nounset = crate::vars::nounset();
    let flow = run.block(tree);
    let code = match flow {
        Flow::Done | Flow::Break | Flow::Continue => 0,
        Flow::Exit(code) | Flow::Failed(code) | Flow::Return(code) => code,
    };
    let code = run.finish(code);
    crate::vars::set_nounset(nounset);
    restore_parameters(saved);
    code
}

/// Runs the text of a script. Returns the exit status; it is also left in `status()`.
pub fn run_text(
    name: &str,
    text: &str,
    args: &[String],
    options: Options,
    runtime: &efi::RuntimeServices,
    files: &mut Files,
) -> i32 {
    if DEPTH[super::vt()].fetch_add(1, Ordering::Relaxed) >= MAX_NESTING {
        DEPTH[super::vt()].fetch_sub(1, Ordering::Relaxed);
        println!("source: scripts nested too deeply");
        super::fail();
        return 1;
    }
    if DEPTH[super::vt()].load(Ordering::Relaxed) == 1 {
        STEPS[super::vt()].store(0, Ordering::Relaxed);
        LIMIT[super::vt()].store(options.limit.clamp(1, MAX_STEPS), Ordering::Relaxed);
        interrupt::clear();
    }
    let code = match parse::parse(text) {
        Err(error) => {
            println!("{name}: {error}");
            2
        }
        Ok(tree) => run_tree(name, &tree, args, options, runtime, files),
    };
    if DEPTH[super::vt()].fetch_sub(1, Ordering::Relaxed) == 1 {
        interrupt::clear();
    }
    set_status(code);
    code
}

/// Reads a script file and runs it.
pub fn run_file(
    path: &str,
    args: &[String],
    options: Options,
    runtime: &efi::RuntimeServices,
    files: &mut Files,
) -> i32 {
    let path = path.trim().trim_matches('"');
    let data = match files.read(path) {
        Ok(data) if data.len() <= MAX_FILE => data,
        Ok(_) => {
            println!("{}: {path}: script larger than {} KiB", options.label, MAX_FILE / 1024);
            super::fail();
            return 1;
        }
        Err(e) => {
            println!("{}: {path}: {e}", options.label);
            super::fail();
            return 1;
        }
    };
    run_text(path, &String::from_utf8_lossy(&data), args, options, runtime, files)
}

/// Is a script running right now on the caller's console?
pub fn running() -> bool {
    running_on(super::vt() as u8)
}

/// Is a script running on console `vt`?
pub fn running_on(vt: u8) -> bool {
    DEPTH.get(vt as usize).is_some_and(|d| d.load(Ordering::Relaxed) > 0)
}
