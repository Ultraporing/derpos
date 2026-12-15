//! Whole-number arithmetic for `$(( ... ))` (shell and DerpScript), as in sh: 64-bit signed numbers (decimal or
//! `0x` hex), variable names without `$` (unset or empty is 0), `+ - * / %`, comparisons `< <= > >= == !=` and
//! `&& || !` giving 1 or 0, unary `-` and parentheses. Overflow, division by zero and anything unknown are errors,
//! never a wrapped or made-up value. The text is untrusted (a script, a typed line): its length and nesting are
//! bounded, so no input can exhaust the stack.

use alloc::string::String;
use alloc::vec::Vec;

const MAX_TEXT: usize = 1000;
const MAX_DEPTH: usize = 32;

#[derive(Clone, PartialEq, Debug)]
enum Token {
    Number(i64),
    Name(String),
    Op(&'static str),
}

const OPS: [&str; 16] = ["<=", ">=", "==", "!=", "&&", "||", "+", "-", "*", "/", "%", "<", ">", "!", "(", ")"];

fn tokens(text: &str) -> Result<Vec<Token>, String> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if c.is_ascii_whitespace() {
            i += 1;
        } else if c.is_ascii_digit() {
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_alphanumeric() {
                i += 1;
            }
            let word = &text[start..i];
            let value = match word.strip_prefix("0x").or_else(|| word.strip_prefix("0X")) {
                Some(hex) => i64::from_str_radix(hex, 16),
                None => word.parse(),
            };
            out.push(Token::Number(value.map_err(|_| alloc::format!("not a number: {word}"))?));
        } else if c.is_ascii_alphabetic() || c == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            out.push(Token::Name(String::from(&text[start..i])));
        } else {
            let op = OPS
                .iter()
                .find(|op| text[i..].starts_with(**op))
                .ok_or_else(|| alloc::format!("unknown character '{}'", text[i..].chars().next().unwrap_or('?')))?;
            out.push(Token::Op(op));
            i += op.len();
        }
    }
    Ok(out)
}

struct Parser<'a> {
    tokens: Vec<Token>,
    at: usize,
    lookup: &'a dyn Fn(&str) -> Option<String>,
}

/// Binary operators from the loosest to the tightest.
const LEVELS: [&[&str]; 6] = [&["||"], &["&&"], &["==", "!="], &["<", "<=", ">", ">="], &["+", "-"], &["*", "/", "%"]];

impl Parser<'_> {
    fn peek_op(&self) -> Option<&'static str> {
        match self.tokens.get(self.at) {
            Some(Token::Op(op)) => Some(op),
            _ => None,
        }
    }

    fn binary(&mut self, level: usize, depth: usize) -> Result<i64, String> {
        if level == LEVELS.len() {
            return self.unary(depth);
        }
        let mut left = self.binary(level + 1, depth)?;
        while let Some(op) = self.peek_op().filter(|op| LEVELS[level].contains(op)) {
            self.at += 1;
            let right = self.binary(level + 1, depth)?;
            left = apply(op, left, right)?;
        }
        Ok(left)
    }

    fn unary(&mut self, depth: usize) -> Result<i64, String> {
        if depth > MAX_DEPTH {
            return Err(String::from("nested too deeply"));
        }
        let token = self.tokens.get(self.at).cloned().ok_or_else(|| String::from("expression ends too early"))?;
        self.at += 1;
        match token {
            Token::Number(n) => Ok(n),
            Token::Name(name) => {
                let value = (self.lookup)(&name).unwrap_or_default();
                let value = value.trim();
                if value.is_empty() {
                    Ok(0)
                } else {
                    value.parse().map_err(|_| alloc::format!("{name} is not a number: {value}"))
                }
            }
            Token::Op("-") => self.unary(depth + 1)?.checked_neg().ok_or_else(overflow),
            Token::Op("+") => self.unary(depth + 1),
            Token::Op("!") => Ok((self.unary(depth + 1)? == 0) as i64),
            Token::Op("(") => {
                let value = self.binary(0, depth + 1)?;
                if self.peek_op() != Some(")") {
                    return Err(String::from("missing )"));
                }
                self.at += 1;
                Ok(value)
            }
            Token::Op(op) => Err(alloc::format!("unexpected {op}")),
        }
    }
}

fn overflow() -> String {
    String::from("number too large")
}

fn apply(op: &str, a: i64, b: i64) -> Result<i64, String> {
    let truth = |x: bool| Ok(x as i64);
    match op {
        "+" => a.checked_add(b).ok_or_else(overflow),
        "-" => a.checked_sub(b).ok_or_else(overflow),
        "*" => a.checked_mul(b).ok_or_else(overflow),
        "/" | "%" if b == 0 => Err(String::from("division by zero")),
        "/" => a.checked_div(b).ok_or_else(overflow),
        "%" => a.checked_rem(b).ok_or_else(overflow),
        "<" => truth(a < b),
        "<=" => truth(a <= b),
        ">" => truth(a > b),
        ">=" => truth(a >= b),
        "==" => truth(a == b),
        "!=" => truth(a != b),
        "&&" => truth(a != 0 && b != 0),
        "||" => truth(a != 0 || b != 0),
        _ => Err(alloc::format!("unknown operator {op}")),
    }
}

/// Evaluates `text`; `lookup` gives a variable's value.
pub fn eval(text: &str, lookup: &dyn Fn(&str) -> Option<String>) -> Result<i64, String> {
    if text.len() > MAX_TEXT {
        return Err(String::from("expression too long"));
    }
    let mut parser = Parser { tokens: tokens(text)?, at: 0, lookup };
    if parser.tokens.is_empty() {
        return Err(String::from("empty expression"));
    }
    let value = parser.binary(0, 0)?;
    match parser.tokens.get(parser.at) {
        None => Ok(value),
        Some(token) => Err(alloc::format!("unexpected {token:?}")),
    }
}

pub fn selftest() -> bool {
    let vars = |name: &str| match name {
        "X" => Some(String::from("7")),
        "E" => Some(String::new()),
        "W" => Some(String::from("abc")),
        _ => None,
    };
    let ok = |text: &str, want: i64| eval(text, &vars) == Ok(want);
    let bad = |text: &str| eval(text, &vars).is_err();
    let deep = alloc::format!("{}1{}", "(".repeat(40), ")".repeat(40));
    ok("1 + 2 * 3", 7)
        && ok("(1 + 2) * 3", 9)
        && ok("X * 2 - 1", 13)
        && ok("-X + E + UNSET", -7)
        && ok("17 / 5 + 17 % 5", 5)
        && ok("-7 / 2", -3)
        && ok("0x10 + 1", 17)
        && ok("3 < 4 && 4 <= 4 && !(2 == 3) || 0", 1)
        && ok("1 - 2 - 3", -4)
        && ok("--5", 5)
        && bad("1 / 0")
        && bad("5 % 0")
        && bad("9223372036854775807 + 1")
        && bad("-9223372036854775807 - 2")
        && bad("(-9223372036854775807 - 1) / -1")
        && bad("W + 1")
        && bad("1 +")
        && bad("(1")
        && bad("1 2")
        && bad("1 ^ 2")
        && bad("")
        && bad("12abc")
        && bad(&deep)
}
