//! MS-DOS batch files (`.BAT`), for old DOS games that start through one (issue #31). This is the interpreter only:
//! it turns a batch file into steps (print a line, run a program, wait for a key, ...) and the host
//! (`shellcmd/dosbat.rs`) carries them out. The file is untrusted: lengths, steps, call depth and the number of
//! variables are bounded.
//!
//! Served: `@`, `REM`, `:label`, `ECHO` (`ON`/`OFF`/`.`/text), `SET`, `%0`-`%9`, `%*`, `%VAR%`, `%%`, `SHIFT`, `GOTO` (also
//! `:EOF`), `CALL file` and `CALL :label`, `IF [NOT] ERRORLEVEL n | EXIST file | a==b`, `FOR %%v IN (...) DO`, `PAUSE`,
//! `CLS`, `CD`, `EXIT [n]`, `LH`/`LOADHIGH`; `PATH`, `PROMPT`, `MODE`, `VER` and the like do nothing. Output redirection
//! to `NUL` is dropped; any other redirection or pipe is reported and the line skipped. Commands that are run (programs,
//! `CD`) are shown first while echo is on, other commands are not.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

const MAX_STEPS: usize = 20_000;
const MAX_LINE: usize = 512;
const MAX_LINES: usize = 4000;
/// A line after its variables are put in; values are cut from such lines, so this bounds them too.
const MAX_EXPANDED: usize = 4096;
/// `IF` and `LH` run the rest of their line: how often one line may do that (each time costs kernel stack).
const MAX_NESTED: usize = 32;
const MAX_VARS: usize = 64;
const MAX_CALLS: usize = 8;
/// Commands that change nothing here.
const IGNORED: &[&str] = &[
    "path", "prompt", "mode", "ver", "verify", "break", "chcp", "title", "color", "keyb", "date", "time", "vol",
    "label",
];

/// What the host does next.
#[derive(Debug, PartialEq)]
pub enum Step {
    /// Print a line.
    Print(String),
    /// Start a program or batch file: the command line, its name first.
    Run(String),
    /// `CALL file args`: a batch file that returns here.
    Call(String),
    Pause,
    Cls,
    Cd(String),
    /// The batch ends with this error level.
    Exit(i32),
    /// Nothing to do for this line.
    Nothing,
    /// The batch ended.
    Done,
    Error(String),
}

pub struct Batch {
    lines: Vec<String>,
    pc: usize,
    vars: Vec<(String, String)>,
    args: Vec<String>,
    echo: bool,
    steps: usize,
    /// `CALL :label`: where to go back to, and the arguments of the caller.
    calls: Vec<(usize, Vec<String>)>,
    /// Lines made by `FOR`, run before the next line of the file.
    queue: VecDeque<String>,
    /// The step that follows the echo of its command line.
    held: Option<Step>,
}

/// The first word of `s` (up to a blank, `=`, `,` or `;`) and what follows it.
fn word(s: &str) -> (&str, &str) {
    let s = s.trim_start();
    let end = s.find([' ', '\t', '=', ',', ';']).unwrap_or(s.len());
    (&s[..end], s[end..].trim_start_matches([' ', '\t', ',', ';']))
}

/// Removes `>nul`, `> NUL`, `2>nul`, `>>nul` from a line.
fn strip_nul(line: &str) -> String {
    let lower = line.to_ascii_lowercase();
    let b = lower.as_bytes();
    let (mut out, mut copied, mut i) = (String::new(), 0, 0);
    while i < b.len() {
        if b[i] == b'>' {
            let start = if i > 0 && b[i - 1].is_ascii_digit() { i - 1 } else { i };
            let mut end = i + 1;
            if b.get(end) == Some(&b'>') {
                end += 1;
            }
            while matches!(b.get(end), Some(b' ' | b'\t')) {
                end += 1;
            }
            if lower[end..].starts_with("nul") && matches!(b.get(end + 3), None | Some(b' ' | b'\t')) {
                out.push_str(&line[copied..start]);
                (copied, i) = (end + 3, end + 3);
                continue;
            }
        }
        i += 1;
    }
    out.push_str(&line[copied..]);
    String::from(out.trim_end())
}

impl Batch {
    /// `args[0]` is the name of the batch file, the others its parameters.
    pub fn new(text: &str, args: Vec<String>) -> Batch {
        let lines = text
            .split('\n')
            .take(MAX_LINES)
            .map(|l| l.trim_end_matches(['\r', '\u{1a}']).chars().take(MAX_LINE).collect())
            .collect();
        Batch {
            lines,
            pc: 0,
            vars: Vec::new(),
            args,
            echo: true,
            steps: 0,
            calls: Vec::new(),
            queue: VecDeque::new(),
            held: None,
        }
    }

    pub fn args(&self) -> &[String] {
        &self.args
    }

    /// The variables there are at the start.
    pub fn seed(&mut self, variables: &[(String, String)]) {
        self.vars = variables.iter().take(MAX_VARS).cloned().collect();
    }

    /// What `SET` has set, as (name, value).
    pub fn variables(&self) -> &[(String, String)] {
        &self.vars
    }

    fn var(&self, name: &str) -> Option<&str> {
        self.vars.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }

    /// `%0`-`%9`, `%NAME%` (unknown: empty) and `%%`.
    fn expand(&self, line: &str) -> String {
        let mut out = String::new();
        let mut rest = line;
        while let Some(at) = rest.find('%') {
            out.push_str(&rest[..at]);
            let after = &rest[at + 1..];
            if let Some(tail) = after.strip_prefix('%') {
                out.push('%');
                rest = tail;
            } else if let Some(tail) = after.strip_prefix('*') {
                out.push_str(&self.args.get(1..).unwrap_or(&[]).join(" "));
                rest = tail;
            } else if let Some(d) = after.chars().next().filter(char::is_ascii_digit) {
                out.push_str(self.args.get(d as usize - '0' as usize).map_or("", String::as_str));
                rest = &after[1..];
            } else if let Some(end) = after.find('%') {
                out.push_str(self.var(&after[..end]).unwrap_or(""));
                rest = &after[end + 1..];
            } else {
                out.push('%');
                rest = after;
            }
        }
        out.push_str(rest);
        out
    }

    fn find_label(&self, label: &str) -> Option<usize> {
        let label = label.trim().trim_start_matches(':');
        self.lines.iter().position(|l| {
            let name = l.trim_start().strip_prefix(':').and_then(|n| n.split_whitespace().next());
            name.is_some_and(|n| n.eq_ignore_ascii_case(label))
        })
    }

    /// The end of the file or `GOTO :EOF`: back to the caller of `CALL :label`, else the batch is done.
    fn finish(&mut self) -> Step {
        self.queue.clear();
        match self.calls.pop() {
            Some((pc, args)) => {
                (self.pc, self.args) = (pc, args);
                Step::Nothing
            }
            None => Step::Done,
        }
    }

    /// The next step. `errorlevel` is the exit code of the last program; `exists` asks whether a file exists.
    pub fn next(&mut self, errorlevel: i32, exists: &mut dyn FnMut(&str) -> bool) -> Step {
        if let Some(step) = self.held.take() {
            return step;
        }
        self.steps += 1;
        if self.steps > MAX_STEPS {
            return Step::Error(String::from("too many steps (an endless loop?)"));
        }
        let raw = match self.queue.pop_front() {
            Some(line) => line,
            None => {
                let Some(line) = self.lines.get(self.pc) else { return self.finish() };
                self.pc += 1;
                line.clone()
            }
        };
        let (quiet, line) = match raw.trim().strip_prefix('@') {
            Some(rest) => (true, rest.trim_start()),
            None => (false, raw.trim()),
        };
        if line.is_empty() || line.starts_with(':') {
            return Step::Nothing;
        }
        let line = strip_nul(&self.expand(line));
        if line.len() > MAX_EXPANDED {
            return Step::Error(String::from("line too long after putting in its variables"));
        }
        if line.contains(['>', '<', '|']) {
            return Step::Print(format!("batch file: redirection and pipes are not supported, line skipped: {line}"));
        }
        let step = self.run_line(&line, errorlevel, exists, 0);
        if self.echo && !quiet && matches!(step, Step::Run(_) | Step::Call(_) | Step::Cd(_)) {
            self.held = Some(step);
            return Step::Print(line);
        }
        step
    }

    fn run_line(&mut self, line: &str, errorlevel: i32, exists: &mut dyn FnMut(&str) -> bool, depth: usize) -> Step {
        if depth > MAX_NESTED {
            return Step::Error(String::from("IF/LH: nested too deep"));
        }
        let (cmd, rest) = word(line);
        let lower = cmd.to_ascii_lowercase();
        if let Some(tail) = lower.strip_prefix("echo") {
            return match tail.chars().next() {
                None => self.echo_text(line[4..].trim()),
                Some('.' | ':' | '(' | '/') => Step::Print(String::from(line[5..].trim_end())),
                _ => Step::Run(String::from(line)),
            };
        }
        if lower.strip_prefix("cd").is_some_and(|p| p.starts_with("..") || p.starts_with('\\')) {
            return Step::Cd(String::from(&cmd[2..]));
        }
        match lower.as_str() {
            "rem" => Step::Nothing,
            "lh" | "loadhigh" => self.run_line(rest, errorlevel, exists, depth + 1),
            "set" => self.set(rest),
            "goto" => {
                let label = rest.trim();
                if label.eq_ignore_ascii_case(":eof") {
                    return self.finish();
                }
                match self.find_label(label) {
                    Some(at) => {
                        self.pc = at;
                        Step::Nothing
                    }
                    None => Step::Error(format!("label not found: {label}")),
                }
            }
            "shift" => {
                if self.args.len() > 1 {
                    self.args.remove(1);
                }
                Step::Nothing
            }
            "if" => self.conditional(rest, errorlevel, exists, depth),
            "for" => self.each(rest),
            "call" => self.call(rest),
            "pause" => Step::Pause,
            "cls" => Step::Cls,
            "cd" | "chdir" if !rest.is_empty() => Step::Cd(String::from(rest)),
            "cd" | "chdir" => Step::Nothing,
            "exit" => {
                // `EXIT /B` inside `CALL :label` only returns from the subroutine
                if rest.split_whitespace().any(|w| w.eq_ignore_ascii_case("/b")) && !self.calls.is_empty() {
                    return self.finish();
                }
                let code = rest.split_whitespace().find_map(|w| w.parse::<i32>().ok());
                Step::Exit(code.unwrap_or(0))
            }
            c if IGNORED.contains(&c) => Step::Nothing,
            _ => Step::Run(String::from(line)),
        }
    }

    fn echo_text(&mut self, text: &str) -> Step {
        match text.to_ascii_lowercase().as_str() {
            "off" => self.echo = false,
            "on" => self.echo = true,
            "" => return Step::Print(format!("ECHO is {}", if self.echo { "on" } else { "off" })),
            _ => return Step::Print(String::from(text)),
        }
        Step::Nothing
    }

    fn set(&mut self, rest: &str) -> Step {
        if rest.starts_with("/") {
            return Step::Print(String::from("batch file: SET /A and SET /P are not supported"));
        }
        let Some((name, value)) = rest.split_once('=') else { return Step::Nothing };
        let name = name.trim();
        if name.is_empty() {
            return Step::Nothing;
        }
        self.vars.retain(|(n, _)| !n.eq_ignore_ascii_case(name));
        if !value.is_empty() && self.vars.len() < MAX_VARS {
            self.vars.push((String::from(name), String::from(value)));
        }
        Step::Nothing
    }

    fn conditional(&mut self, rest: &str, errorlevel: i32, exists: &mut dyn FnMut(&str) -> bool, depth: usize) -> Step {
        let (mut first, mut r) = word(rest);
        let not = first.eq_ignore_ascii_case("not");
        if not {
            (first, r) = word(r);
        }
        let (holds, command) = if first.eq_ignore_ascii_case("errorlevel") {
            let (n, after) = word(r);
            (errorlevel >= n.parse().unwrap_or(i32::MAX), after)
        } else if first.eq_ignore_ascii_case("exist") {
            let (file, after) = word(r);
            (exists(file.trim_matches('"')), after)
        } else {
            // a==b: the left side may hold blanks only inside quotes; the right side ends at the next blank
            let whole = rest.trim_start();
            let whole = if not { word(whole).1 } else { whole };
            let Some((left, right)) = whole.split_once("==") else {
                return Step::Error(format!("IF: not understood: {rest}"));
            };
            let right = right.trim_start();
            let end = right.find([' ', '\t']).unwrap_or(right.len());
            (left.trim() == &right[..end], right[end..].trim_start())
        };
        if holds != not { self.run_line(command, errorlevel, exists, depth + 1) } else { Step::Nothing }
    }

    /// `FOR %v IN (a b c) DO command` (the `%%v` of the file arrived as `%v`): one line per item, in the queue.
    fn each(&mut self, rest: &str) -> Step {
        let (var, r) = word(rest);
        let (keyword, r) = word(r);
        let (Some(name), true) = (var.strip_prefix('%'), keyword.eq_ignore_ascii_case("in")) else {
            return Step::Error(format!("FOR: not understood: {rest}"));
        };
        let Some((items, after)) = r.trim_start().strip_prefix('(').and_then(|l| l.split_once(')')) else {
            return Step::Error(format!("FOR: not understood: {rest}"));
        };
        let (keyword, command) = word(after);
        if name.chars().count() != 1 || !keyword.eq_ignore_ascii_case("do") {
            return Step::Error(format!("FOR: not understood: {rest}"));
        }
        let mut lines = Vec::new();
        for item in items.split([' ', '\t', ',', ';']).filter(|i| !i.is_empty()).take(256) {
            lines.push(command.replace(var, item));
        }
        for line in lines.into_iter().rev() {
            self.queue.push_front(line);
        }
        Step::Nothing
    }

    fn call(&mut self, rest: &str) -> Step {
        let Some(label) = rest.trim().strip_prefix(':') else { return Step::Call(String::from(rest.trim())) };
        let (name, params) = word(label);
        let Some(at) = self.find_label(name) else { return Step::Error(format!("label not found: {name}")) };
        if self.calls.len() >= MAX_CALLS {
            return Step::Error(String::from("CALL: nested too deep"));
        }
        let mut args = alloc::vec![String::from(name)];
        args.extend(params.split_whitespace().map(String::from));
        self.calls.push((self.pc, core::mem::replace(&mut self.args, args)));
        self.pc = at;
        Step::Nothing
    }
}

pub fn selftest() -> bool {
    // the steps of a batch file, with the error level and the files that exist as given
    fn drive(text: &str, args: &[&str], level: i32, files: &[&str]) -> Vec<String> {
        let mut batch = Batch::new(text, args.iter().map(|a| String::from(*a)).collect());
        let mut out = Vec::new();
        let mut exists = |f: &str| files.contains(&f);
        for _ in 0..30_000 {
            match batch.next(level, &mut exists) {
                Step::Done => break,
                Step::Nothing => {}
                step @ Step::Error(_) => {
                    out.push(format!("{step:?}"));
                    break;
                }
                step => out.push(format!("{step:?}")),
            }
        }
        out
    }
    let run = |s: &str| format!("Run({s:?})");
    let print = |s: &str| format!("Print({s:?})");
    let game = "@echo off\r\nset SND=sb\r\nif %1==x goto skip\r\necho hello %SND%\r\n:skip\r\nlh game.exe %2 > nul\r\nif errorlevel 3 echo failed\r\nif not exist a.dat echo nodat\r\nfor %%f in (a b) do echo f=%%f\r\ncall :sub 7\r\necho back\r\ngoto :eof\r\n:sub\r\necho sub %1\r\n";
    let a = drive(game, &["g.bat", "y", "-v"], 3, &[]);
    let b = drive(game, &["g.bat", "x"], 0, &["a.dat"]);
    let none = drive("@echo off\r\necho a | more\r\necho x>>y\r\nbogus", &[], 0, &[]);
    let looped = drive(":a\r\ngoto a", &[], 0, &[]);
    // a variable that doubles itself, and a long chain of commands that run the rest of the line
    let doubling = format!("@echo off\r\nset A=0123456789\r\n{}echo %A%", "set A=%A%%A%\r\n".repeat(12));
    let grown = drive(&doubling, &[], 0, &[]);
    let chained = drive(&format!("{}echo x", "lh ".repeat(100)), &[], 0, &[]);
    grown.last().is_some_and(|s| s.contains("line too long"))
        && chained.last().is_some_and(|s| s.contains("nested too deep"))
        && a == [
            print("hello sb"),
            run("game.exe -v"),
            print("failed"),
            print("nodat"),
            print("f=a"),
            print("f=b"),
            print("sub 7"),
            print("back"),
        ]
        && b == [run("game.exe"), print("f=a"), print("f=b"), print("sub 7"), print("back")]
        && none.len() == 3
        && none[0].contains("not supported")
        && none[2] == run("bogus")
        && looped.last().is_some_and(|s| s.contains("too many steps"))
        && strip_nul("game 2> NUL").as_str() == "game"
        && strip_nul("echo a>b").as_str() == "echo a>b"
}
