//! DerpScript parser: the whole file is checked and turned into a tree before a single command runs, so
//! a missing `end` is reported with its line number and nothing has happened yet.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

pub const MAX_LINES: usize = 10_000;
pub const MAX_LINE: usize = 1000;
pub const MAX_DEPTH: usize = 16;

pub struct Command {
    pub line: usize,
    pub text: String,
    /// `@`: do not show the line when it runs.
    pub quiet: bool,
    /// `-`: a failure does not stop the script.
    pub ignore: bool,
}

pub enum Node {
    Command(Command),
    If {
        condition: Command,
        then: Vec<Node>,
        otherwise: Vec<Node>,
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

/// Words a function may not be named (they mean something to the script or the shell's flow).
const RESERVED: [&str; 13] =
    ["if", "else", "end", "repeat", "function", "return", "exit", "trace", "then", "while", "for", "break", "continue"];

enum Stop {
    End(usize),
    Else(usize),
    Eof,
}

struct Parser<'a> {
    lines: Vec<(usize, &'a str)>,
    at: usize,
    /// Functions defined so far.
    names: Vec<String>,
    /// Loops the line being parsed is inside of (0 in a function's own top level).
    loops: usize,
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
    Command { line, text: String::from(text), quiet, ignore }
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
                "if" => {
                    let condition = rest.strip_suffix(" then").unwrap_or(rest).trim();
                    if condition.is_empty() || condition == "then" {
                        return Err(format!("line {number}: if needs a command"));
                    }
                    let condition = command(number, quiet, ignore, condition);
                    let (then, stop) = self.block(depth + 1)?;
                    let otherwise = match stop {
                        Stop::End(_) => Vec::new(),
                        Stop::Else(_) => match self.block(depth + 1)? {
                            (nodes, Stop::End(_)) => nodes,
                            (_, Stop::Else(line)) => return Err(format!("line {line}: a second else")),
                            (_, Stop::Eof) => return Err(format!("line {number}: if without end")),
                        },
                        Stop::Eof => return Err(format!("line {number}: if without end")),
                    };
                    nodes.push(Node::If { condition, then, otherwise });
                }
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
                _ => nodes.push(Node::Command(command(number, quiet, ignore, text))),
            }
        }
        Ok((nodes, Stop::Eof))
    }
}

/// Parses a script; the error names the line.
pub fn parse(text: &str) -> Result<Vec<Node>, String> {
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    let mut lines = Vec::new();
    for (i, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.chars().count() > MAX_LINE {
            return Err(format!("line {}: longer than {MAX_LINE} characters", i + 1));
        }
        if lines.len() >= MAX_LINES {
            return Err(format!("more than {MAX_LINES} lines"));
        }
        lines.push((i + 1, line));
    }
    let mut parser = Parser { lines, at: 0, names: Vec::new(), loops: 0 };
    match parser.block(0)? {
        (nodes, Stop::Eof) => Ok(nodes),
        (_, Stop::End(line)) => Err(format!("line {line}: end without if, loop or function")),
        (_, Stop::Else(line)) => Err(format!("line {line}: else without if")),
    }
}
