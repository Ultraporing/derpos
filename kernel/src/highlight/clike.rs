//! The tokenizer for languages in the family of C: Rust and C/C++. Comments (`//`, `/* */`, nested in Rust),
//! strings and characters with escapes, Rust raw strings and lifetimes, numbers, keywords, types, constants,
//! calls and macros, C preprocessor lines. Every step moves forward by at least one character.

use super::{BLOCK_COMMENT, Class, NORMAL, RAW_STRING, STRING, State};

pub struct Syntax {
    keywords: &'static [&'static str],
    types: &'static [&'static str],
    constants: &'static [&'static str],
    /// Rust: nested block comments, strings over several lines, raw strings, lifetimes, `name!` macros.
    rust: bool,
}

pub const RUST: Syntax = Syntax {
    keywords: &[
        "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern", "fn", "for",
        "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub", "ref", "return", "self", "Self",
        "static", "struct", "super", "trait", "type", "unsafe", "use", "where", "while", "yield",
    ],
    types: &[
        "bool", "char", "str", "u8", "u16", "u32", "u64", "u128", "usize", "i8", "i16", "i32", "i64", "i128", "isize",
        "f32", "f64",
    ],
    constants: &["true", "false", "None", "Some", "Ok", "Err"],
    rust: true,
};

pub const C: Syntax = Syntax {
    keywords: &[
        "auto",
        "break",
        "case",
        "catch",
        "class",
        "const",
        "constexpr",
        "continue",
        "default",
        "delete",
        "do",
        "else",
        "enum",
        "extern",
        "for",
        "goto",
        "if",
        "inline",
        "namespace",
        "new",
        "operator",
        "private",
        "protected",
        "public",
        "register",
        "return",
        "sizeof",
        "static",
        "struct",
        "switch",
        "template",
        "this",
        "throw",
        "try",
        "typedef",
        "typename",
        "union",
        "using",
        "virtual",
        "volatile",
        "while",
    ],
    types: &[
        "bool", "char", "double", "float", "int", "long", "short", "signed", "unsigned", "void", "size_t", "int8_t",
        "int16_t", "int32_t", "int64_t", "uint8_t", "uint16_t", "uint32_t", "uint64_t", "wchar_t",
    ],
    constants: &["true", "false", "NULL", "nullptr"],
    rust: false,
};

/// Does `word` spell `s`?
pub fn is(word: &[char], s: &str) -> bool {
    s.len() == word.len() && s.chars().zip(word).all(|(a, &b)| a == b)
}

pub fn starts(line: &[char], at: usize, s: &str) -> bool {
    s.chars().enumerate().all(|(k, c)| line.get(at + k) == Some(&c))
}

pub fn ident_start(c: char) -> bool {
    c == '_' || c.is_alphabetic()
}

pub fn ident(c: char) -> bool {
    c == '_' || c.is_alphanumeric()
}

/// The end of a number starting at `at` (digits, letters of a suffix or base, `_` and a decimal point).
pub fn number_end(line: &[char], mut at: usize) -> usize {
    while at < line.len() && (line[at].is_ascii_alphanumeric() || line[at] == '_' || line[at] == '.') {
        if line[at] == '.' && !line.get(at + 1).is_some_and(char::is_ascii_digit) {
            break; // `1..5` or a method call on a number
        }
        at += 1;
    }
    at
}

fn fill(out: &mut [Class], from: usize, to: usize, class: Class) {
    let len = out.len();
    out[from.min(len)..to.min(len)].fill(class);
}

/// Inside a block comment from `at`: where it ends (the state is NORMAL again) or the line's end.
fn block_comment(syntax: &Syntax, state: &mut State, line: &[char], out: &mut [Class], mut at: usize) -> usize {
    while at < line.len() {
        if starts(line, at, "*/") {
            fill(out, at, at + 2, Class::Comment);
            at += 2;
            state.n = state.n.saturating_sub(1);
            if state.n == 0 {
                *state = State::default();
                return at;
            }
        } else if syntax.rust && starts(line, at, "/*") {
            fill(out, at, at + 2, Class::Comment);
            at += 2;
            state.n = state.n.saturating_add(1);
        } else {
            out[at] = Class::Comment;
            at += 1;
        }
    }
    at
}

/// Inside a string from `at` (after its quote): where it ends, else the line's end. A C string goes on only after
/// a `\` at the end of the line, a Rust string always.
fn string(syntax: &Syntax, state: &mut State, line: &[char], out: &mut [Class], mut at: usize) -> usize {
    while at < line.len() {
        out[at] = Class::Str;
        match line[at] {
            '\\' => {
                fill(out, at, at + 2, Class::Str);
                at += 2;
            }
            '"' => {
                *state = State::default();
                return at + 1;
            }
            _ => at += 1,
        }
    }
    let goes_on = syntax.rust || line.last() == Some(&'\\');
    *state = if goes_on { State { kind: STRING, n: b'"' } } else { State::default() };
    line.len()
}

/// Inside a Rust raw string with `state.n` hashes.
fn raw_string(state: &mut State, line: &[char], out: &mut [Class], mut at: usize) -> usize {
    let hashes = state.n as usize;
    while at < line.len() {
        out[at] = Class::Str;
        if line[at] == '"' && (1..=hashes).all(|k| line.get(at + k) == Some(&'#')) {
            fill(out, at, at + 1 + hashes, Class::Str);
            *state = State::default();
            return at + 1 + hashes;
        }
        at += 1;
    }
    line.len()
}

/// A quote: a character literal if it closes soon (`'a'`, `'\n'`, `'\u{1F600}'`), else (Rust) a lifetime.
fn quote(syntax: &Syntax, line: &[char], out: &mut [Class], at: usize) -> usize {
    let close = if line.get(at + 1) == Some(&'\\') {
        (at + 3..line.len().min(at + 13)).find(|&k| line[k] == '\'')
    } else {
        (line.get(at + 2) == Some(&'\'')).then_some(at + 2)
    };
    if let Some(end) = close {
        fill(out, at, end + 1, Class::Str);
        return end + 1;
    }
    if syntax.rust {
        let mut end = at + 1;
        while end < line.len() && ident(line[end]) {
            end += 1;
        }
        fill(out, at, end, Class::Type);
        return end.max(at + 1);
    }
    out[at] = Class::Str;
    at + 1
}

/// A word: keyword, type, constant, call or macro.
fn word(syntax: &Syntax, line: &[char], out: &mut [Class], at: usize) -> usize {
    let mut end = at;
    while end < line.len() && ident(line[end]) {
        end += 1;
    }
    let w = &line[at..end];
    let next = line[end..].iter().position(|c| *c != ' ').map(|k| line[end + k]);
    let class = if syntax.keywords.iter().any(|k| is(w, k)) {
        Class::Keyword
    } else if syntax.types.iter().any(|k| is(w, k)) {
        Class::Type
    } else if syntax.constants.iter().any(|k| is(w, k)) {
        Class::Constant
    } else if syntax.rust && line.get(end) == Some(&'!') && line.get(end + 1) != Some(&'=') {
        fill(out, at, end + 1, Class::Function);
        return end + 1;
    } else if next == Some('(') {
        Class::Function
    } else if syntax.rust && w[0].is_uppercase() {
        Class::Type
    } else {
        Class::Plain
    };
    fill(out, at, end, class);
    end
}

/// Classifies one line.
pub fn line(syntax: &Syntax, state: &mut State, line: &[char], out: &mut [Class]) {
    let mut at = match state.kind {
        BLOCK_COMMENT => block_comment(syntax, state, line, out, 0),
        STRING => string(syntax, state, line, out, 0),
        RAW_STRING => raw_string(state, line, out, 0),
        _ => {
            *state = State::default();
            0
        }
    };
    if !syntax.rust && state.kind == NORMAL {
        let first = line.iter().position(|c| !c.is_whitespace());
        if let Some(hash) = first.filter(|&k| k >= at && line[k] == '#') {
            let end =
                (hash..line.len()).find(|&k| starts(line, k, "//") || starts(line, k, "/*")).unwrap_or(line.len());
            fill(out, hash, end, Class::Preproc);
            at = end;
        }
    }
    while at < line.len() && state.kind == NORMAL {
        let c = line[at];
        let before_ident = at > 0 && ident(line[at - 1]);
        at = if starts(line, at, "//") {
            fill(out, at, line.len(), Class::Comment);
            line.len()
        } else if starts(line, at, "/*") {
            fill(out, at, at + 2, Class::Comment);
            *state = State { kind: BLOCK_COMMENT, n: 1 };
            block_comment(syntax, state, line, out, at + 2)
        } else if c == '"' {
            out[at] = Class::Str;
            string(syntax, state, line, out, at + 1)
        } else if syntax.rust && !before_ident && c == 'r' && matches!(line.get(at + 1), Some('"' | '#')) {
            let hashes = line[at + 1..].iter().take_while(|&&h| h == '#').count();
            if line.get(at + 1 + hashes) == Some(&'"') && hashes < 256 {
                fill(out, at, at + 2 + hashes, Class::Str);
                *state = State { kind: RAW_STRING, n: hashes as u8 };
                raw_string(state, line, out, at + 2 + hashes)
            } else {
                word(syntax, line, out, at)
            }
        } else if c == '\'' {
            quote(syntax, line, out, at)
        } else if c.is_ascii_digit() && !before_ident {
            let end = number_end(line, at);
            fill(out, at, end, Class::Number);
            end
        } else if ident_start(c) {
            word(syntax, line, out, at)
        } else {
            at + 1
        };
    }
}
