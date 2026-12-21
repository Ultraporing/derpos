//! DerpScript parser: the whole file is checked and turned into a tree before a single command runs, so
//! a missing `end` is reported with its line number and nothing has happened yet.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::here::{self, Bodies, Here, Spec};

pub const MAX_LINES: usize = 10_000;
pub const MAX_LINE: usize = 1000;
pub const MAX_DEPTH: usize = 16;
const MAX_CLAUSES: usize = 256;

pub struct Command {
    pub line: usize,
    pub text: String,
    /// `@`: do not show the line when it runs.
    pub quiet: bool,
    /// `-`: a failure does not stop the script.
    pub ignore: bool,
    /// `<<TAG` or `<<< text`: what the command reads.
    pub here: Option<Here>,
}

pub enum Node {
    Command(Command),
    /// `if` and its `elif`s: the first condition that succeeds runs its body, else the `else` part.
    If {
        branches: Vec<(Command, Vec<Node>)>,
        otherwise: Vec<Node>,
    },
    /// `case WORD in` ... `PATTERN|PATTERN)` body `;;` ... `end`: the first clause with a matching pattern runs.
    Case {
        line: usize,
        word: String,
        clauses: Vec<Clause>,
    },
    /// `repeat N [VARIABLE]`: the body N times; the variable gets 1, 2, ...
    Repeat {
        head: Command,
        body: Vec<Node>,
    },
    /// `while <command>` ... `end`: the body as long as the command succeeds.
    While {
        condition: Command,
        body: Vec<Node>,
    },
    /// `for VAR in WORDS` ... `end`: the body once per word (the words are expanded when the loop starts).
    For {
        line: usize,
        variable: String,
        items: String,
        body: Vec<Node>,
    },
    /// `function NAME` ... `end`: defined for the whole script (only at its top level); `NAME args` runs the body
    /// with `$1`.. set, `return [code]` leaves it.
    Function {
        name: String,
        body: Vec<Node>,
    },
}

pub struct Clause {
    /// The patterns as written, separated by `|` (variables are expanded when the clause is tried).
    pub patterns: String,
    pub body: Vec<Node>,
}

/// Words a function may not be named (they mean something to the script or the shell's flow).
const RESERVED: [&str; 17] = [
    "if", "else", "elif", "end", "repeat", "function", "return", "exit", "trace", "then", "while", "for", "break",
    "continue", "case", "local", "do",
];

enum Stop {
    End(usize),
    Else(usize),
    /// `elif` or `else if`, with its condition.
    Elif(Command),
    /// `;;`: the end of a `case` clause.
    Semi(usize),
    Eof,
}

struct Parser<'a> {
    lines: Vec<(usize, &'a str)>,
    at: usize,
    /// Functions defined so far.
    names: Vec<String>,
    /// Loops the line being parsed is inside of (0 in a function's own top level).
    loops: usize,
    /// The bodies of the here-documents, not yet given to their command.
    bodies: Bodies,
}

/// Splits off the `@` and `-` markers in front of a line.
fn markers(line: &str) -> (bool, bool, &str) {
    let (mut quiet, mut ignore, mut rest) = (false, false, line);
    while let Some(c) = rest.chars().next() {
        match c {
            '@' => quiet = true,
            '-' if rest.chars().nth(1).is_some_and(|n| n == '@' || n.is_whitespace() || n.is_alphabetic()) => {
                ignore = true
            }
            _ => break,
        }
        rest = rest[1..].trim_start();
    }
    (quiet, ignore, rest)
}

fn command(line: usize, quiet: bool, ignore: bool, text: &str) -> Command {
    Command { line, text: String::from(text), quiet, ignore, here: None }
}

/// The condition of an `if` or `elif` line (`then` at the end is allowed).
fn condition(number: usize, quiet: bool, ignore: bool, rest: &str, what: &str) -> Result<Command, String> {
    let text = rest.strip_suffix(" then").unwrap_or(rest).trim();
    if text.is_empty() || text == "then" {
        return Err(format!("line {number}: {what} needs a command"));
    }
    refuse_here(number, text)?;
    Ok(command(number, quiet, ignore, text))
}

/// A condition line cannot take input: `<<` and `<<<` belong on a plain command line.
fn refuse_here(number: usize, text: &str) -> Result<(), String> {
    match here::split(text) {
        Some(_) => Err(format!("line {number}: a here-document or here-string goes on a plain command line")),
        None => Ok(()),
    }
}

impl Parser<'_> {
    /// The body of a loop up to its `end`.
    fn loop_body(&mut self, depth: usize, number: usize, what: &str) -> Result<Vec<Node>, String> {
        self.loops += 1;
        let result = self.block(depth + 1);
        self.loops -= 1;
        match result? {
            (body, Stop::End(_)) => Ok(body),
            _ => Err(format!("line {number}: {what} without end")),
        }
    }

    /// `case WORD in`, its clauses and the `end`.
    fn case(&mut self, depth: usize, number: usize, rest: &str) -> Result<Node, String> {
        let word = rest.strip_suffix(" in").map(str::trim).filter(|w| !w.is_empty());
        let Some(word) = word else {
            return Err(format!("line {number}: usage: case WORD in"));
        };
        let mut clauses = Vec::new();
        loop {
            let Some(&(at, text)) = self.lines.get(self.at) else {
                return Err(format!("line {number}: case without end"));
            };
            self.at += 1;
            if text == "end" {
                break;
            }
            let patterns = text.strip_suffix(')').map(|p| p.trim().trim_start_matches('(').trim());
            let Some(patterns) = patterns.filter(|p| !p.is_empty() && p.split('|').all(|x| !x.trim().is_empty()))
            else {
                return Err(format!("line {at}: a case clause is PATTERN) or PATTERN|PATTERN)"));
            };
            if clauses.len() >= MAX_CLAUSES {
                return Err(format!("line {at}: more than {MAX_CLAUSES} clauses in a case"));
            }
            let (body, stop) = self.block(depth + 1)?;
            clauses.push(Clause { patterns: String::from(patterns), body });
            match stop {
                Stop::Semi(_) => {}
                Stop::End(_) => break,
                _ => return Err(format!("line {number}: case without end")),
            }
        }
        Ok(Node::Case { line: number, word: String::from(word), clauses })
    }

    fn block(&mut self, depth: usize) -> Result<(Vec<Node>, Stop), String> {
        if depth > MAX_DEPTH {
            return Err(format!("line {}: blocks nested more than {MAX_DEPTH} deep", self.lines[self.at - 1].0));
        }
        let mut nodes = Vec::new();
        while let Some(&(number, raw)) = self.lines.get(self.at) {
            self.at += 1;
            let (quiet, ignore, text) = markers(raw);
            let (word, rest) = text.split_once(char::is_whitespace).map_or((text, ""), |(w, r)| (w, r.trim()));
            match word {
                "end" if rest.is_empty() => return Ok((nodes, Stop::End(number))),
                "else" if rest.is_empty() => return Ok((nodes, Stop::Else(number))),
                "elif" => return Ok((nodes, Stop::Elif(condition(number, quiet, ignore, rest, "elif")?))),
                "else" if rest.starts_with("if ") => {
                    return Ok((nodes, Stop::Elif(condition(number, quiet, ignore, &rest[3..], "else if")?)));
                }
                ";;" if rest.is_empty() => return Ok((nodes, Stop::Semi(number))),
                "if" => {
                    let mut next = condition(number, quiet, ignore, rest, "if")?;
                    let (mut branches, mut otherwise) = (Vec::new(), Vec::new());
                    loop {
                        let (body, stop) = self.block(depth + 1)?;
                        branches.push((next, body));
                        match stop {
                            Stop::End(_) => break,
                            Stop::Elif(condition) => next = condition,
                            Stop::Else(_) => match self.block(depth + 1)? {
                                (nodes, Stop::End(_)) => {
                                    otherwise = nodes;
                                    break;
                                }
                                (_, Stop::Else(line)) => return Err(format!("line {line}: a second else")),
                                (_, Stop::Elif(c)) => return Err(format!("line {}: elif after else", c.line)),
                                _ => return Err(format!("line {number}: if without end")),
                            },
                            _ => return Err(format!("line {number}: if without end")),
                        }
                    }
                    nodes.push(Node::If { branches, otherwise });
                }
                "case" => nodes.push(self.case(depth, number, rest)?),
                "repeat" => {
                    if rest.is_empty() {
                        return Err(format!("line {number}: repeat needs a number"));
                    }
                    let body = self.loop_body(depth, number, "repeat")?;
                    nodes.push(Node::Repeat { head: command(number, quiet, ignore, rest), body });
                }
                "while" => {
                    let condition = rest.strip_suffix(" do").unwrap_or(rest).trim();
                    if condition.is_empty() {
                        return Err(format!("line {number}: while needs a command"));
                    }
                    refuse_here(number, condition)?;
                    let body = self.loop_body(depth, number, "while")?;
                    nodes.push(Node::While { condition: command(number, quiet, ignore, condition), body });
                }
                "for" => {
                    let (variable, items) = match rest.split_once(char::is_whitespace) {
                        Some((v, r)) => (v, r.trim()),
                        None => (rest, ""),
                    };
                    let items = items.strip_prefix("in").filter(|r| r.is_empty() || r.starts_with(' '));
                    let valid = !variable.is_empty()
                        && variable.len() <= 32
                        && variable.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                        && !variable.starts_with(|c: char| c.is_ascii_digit());
                    let (true, Some(items)) = (valid, items) else {
                        return Err(format!("line {number}: usage: for NAME in WORD..."));
                    };
                    let items = String::from(items.trim().strip_suffix(" do").unwrap_or(items.trim()));
                    let body = self.loop_body(depth, number, "for")?;
                    nodes.push(Node::For { line: number, variable: String::from(variable), items, body });
                }
                "break" | "continue" if rest.is_empty() => {
                    if self.loops == 0 {
                        return Err(format!("line {number}: {word} outside of a loop"));
                    }
                    nodes.push(Node::Command(command(number, quiet, ignore, text)));
                }
                "function" => {
                    let name = rest;
                    let valid = !name.is_empty()
                        && name.len() <= 32
                        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
                        && !name.starts_with(|c: char| c.is_ascii_digit() || c == '-')
                        && !RESERVED.contains(&name);
                    if !valid {
                        return Err(format!("line {number}: function needs a name (letters, digits, _ and -)"));
                    }
                    if depth > 0 {
                        return Err(format!("line {number}: a function is defined only at the top of the script"));
                    }
                    if self.names.iter().any(|n| n == name) {
                        return Err(format!("line {number}: function {name} is defined twice"));
                    }
                    let outer = core::mem::replace(&mut self.loops, 0);
                    let (body, stop) = self.block(depth + 1)?;
                    self.loops = outer;
                    if !matches!(stop, Stop::End(_)) {
                        return Err(format!("line {number}: function without end"));
                    }
                    self.names.push(String::from(name));
                    nodes.push(Node::Function { name: String::from(name), body });
                }
                _ => nodes.push(Node::Command(self.plain(number, quiet, ignore, text))),
            }
        }
        Ok((nodes, Stop::Eof))
    }

    /// A command line, with the here-document or here-string it asks for.
    fn plain(&mut self, number: usize, quiet: bool, ignore: bool, text: &str) -> Command {
        let Some((cut, spec)) = here::split(text) else { return command(number, quiet, ignore, text) };
        let here = match spec {
            Spec::Document { .. } => {
                let at = self.bodies.iter().position(|(line, _)| *line == number);
                at.map(|at| self.bodies.remove(at).1)
            }
            Spec::Text { text, expand } => Some(Here { text: text + "\n", expand }),
        };
        Command { here, ..command(number, quiet, ignore, &cut) }
    }
}

/// Parses a script; the error names the line.
pub fn parse(text: &str) -> Result<Vec<Node>, String> {
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    let all: Vec<&str> = text.lines().collect();
    let (mut lines, mut bodies, mut i) = (Vec::new(), Vec::new(), 0);
    while i < all.len() {
        let (number, line) = (i + 1, all[i].trim());
        i += 1;
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.chars().count() > MAX_LINE {
            return Err(format!("line {number}: longer than {MAX_LINE} characters"));
        }
        if lines.len() >= MAX_LINES {
            return Err(format!("more than {MAX_LINES} lines"));
        }
        if let Some((_, Spec::Document { tag, tabs, expand })) = here::split(line) {
            let (text, next) = here::collect(&all, i, &tag, tabs)
                .map_err(|why| format!("line {number}: the here-document {why} ({tag})"))?;
            bodies.push((number, Here { text, expand }));
            i = next;
        }
        lines.push((number, line));
    }
    let mut parser = Parser { lines, at: 0, names: Vec::new(), loops: 0, bodies };
    let tree = match parser.block(0)? {
        (nodes, Stop::Eof) => nodes,
        (_, Stop::End(line)) => return Err(format!("line {line}: end without if, loop or function")),
        (_, Stop::Else(line)) => return Err(format!("line {line}: else without if")),
        (_, Stop::Elif(c)) => return Err(format!("line {}: elif without if", c.line)),
        (_, Stop::Semi(line)) => return Err(format!("line {line}: ;; outside of a case")),
    };
    match parser.bodies.first() {
        Some((line, _)) => Err(format!("line {line}: a here-document goes on a plain command line")),
        None => Ok(tree),
    }
}
