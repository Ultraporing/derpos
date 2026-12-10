//! Checks of the tokenizers for `selftest`: what each language marks, a state carried over lines, and hostile
//! input (strings and comments that never close, very long lines, escape and raw bytes, every character class
//! glued together), which must end without a panic in bounded time and stay plain where nothing was recognized.

use super::{Class, Lang, MAX_SCAN, State, classify, input, lang_for};
use alloc::string::String;
use alloc::vec::Vec;

/// Classifies `lines` in order; the classes of line `at`.
fn classes_of(lang: Lang, lines: &[&str], at: usize) -> (Vec<char>, Vec<Class>) {
    let (mut state, mut out) = (State::default(), Vec::new());
    let mut result = (Vec::new(), Vec::new());
    for (n, line) in lines.iter().enumerate() {
        let chars: Vec<char> = line.chars().collect();
        classify(lang, &mut state, &chars, &mut out);
        if n == at {
            result = (chars, out.clone());
        }
    }
    result
}

/// Has every character of `part` (its first place in line `at`) the class?
fn has(lang: Lang, lines: &[&str], at: usize, part: &str, class: Class) -> bool {
    let (chars, classes) = classes_of(lang, lines, at);
    let wanted: Vec<char> = part.chars().collect();
    let Some(start) = chars.windows(wanted.len()).position(|w| w == wanted.as_slice()) else { return false };
    classes[start..start + wanted.len()].iter().all(|&c| c == class)
}

fn languages() -> bool {
    let rust = ["fn main() { // hi", "    let s = \"a\\\"b\"; /* one /* two */ still */ 'a' 'life", "}"];
    let c = ["#include <stdio.h>", "int x = 0x1F; /* open", "close */ return NULL;"];
    let ds = ["# a comment", "@-echo \"hi $X\" -n # not a comment", "if test $1 -gt 0", "end"];
    let sh = ["echo 'open", "still' $HOME # gone"];
    let ini = ["[Display]", "Colors = yes", "; note", "Zoom=150"];
    let json = ["{\"key\": \"value\", \"n\": -12.5, \"t\": true}"];
    let md = ["# Title", "- item with `code` and **bold** [a](b)", "```", "# not a heading", "```"];
    has(Lang::Rust, &rust, 0, "fn", Class::Keyword)
        && has(Lang::Rust, &rust, 0, "main", Class::Function)
        && has(Lang::Rust, &rust, 0, "// hi", Class::Comment)
        && has(Lang::Rust, &rust, 1, "\"a\\\"b\"", Class::Str)
        && has(Lang::Rust, &rust, 1, "/* one /* two */ still */", Class::Comment)
        && has(Lang::Rust, &rust, 1, "'a'", Class::Str)
        && has(Lang::Rust, &rust, 1, "'life", Class::Type)
        && has(Lang::C, &c, 0, "#include <stdio.h>", Class::Preproc)
        && has(Lang::C, &c, 1, "0x1F", Class::Number)
        && has(Lang::C, &c, 1, "int", Class::Type)
        && has(Lang::C, &c, 2, "close */", Class::Comment)
        && has(Lang::C, &c, 2, "return", Class::Keyword)
        && has(Lang::C, &c, 2, "NULL", Class::Constant)
        && has(Lang::DerpScript, &ds, 0, "# a comment", Class::Comment)
        && has(Lang::DerpScript, &ds, 1, "@-", Class::Preproc)
        && has(Lang::DerpScript, &ds, 1, "echo", Class::Function)
        && has(Lang::DerpScript, &ds, 1, "\"hi ", Class::Str)
        && has(Lang::DerpScript, &ds, 1, "$X", Class::Variable)
        && has(Lang::DerpScript, &ds, 1, "-n", Class::Option)
        && has(Lang::DerpScript, &ds, 1, "# not", Class::Plain)
        && has(Lang::DerpScript, &ds, 2, "if", Class::Keyword)
        && has(Lang::DerpScript, &ds, 2, "$1", Class::Variable)
        && has(Lang::Shell, &sh, 1, "still'", Class::Str)
        && has(Lang::Shell, &sh, 1, "$HOME", Class::Variable)
        && has(Lang::Shell, &sh, 1, "# gone", Class::Comment)
        && has(Lang::Ini, &ini, 0, "[Display]", Class::Section)
        && has(Lang::Ini, &ini, 1, "Colors", Class::Key)
        && has(Lang::Ini, &ini, 1, "yes", Class::Constant)
        && has(Lang::Ini, &ini, 2, "; note", Class::Comment)
        && has(Lang::Ini, &ini, 3, "150", Class::Number)
        && has(Lang::Json, &json, 0, "\"key\"", Class::Key)
        && has(Lang::Json, &json, 0, "\"value\"", Class::Str)
        && has(Lang::Json, &json, 0, "-12.5", Class::Number)
        && has(Lang::Json, &json, 0, "true", Class::Constant)
        && has(Lang::Markdown, &md, 0, "# Title", Class::Heading)
        && has(Lang::Markdown, &md, 1, "- ", Class::Keyword)
        && has(Lang::Markdown, &md, 1, "`code`", Class::Code)
        && has(Lang::Markdown, &md, 1, "**bold**", Class::Emphasis)
        && has(Lang::Markdown, &md, 1, "[a](b)", Class::Link)
        && has(Lang::Markdown, &md, 3, "# not a heading", Class::Code)
}

/// The command line: known and unknown commands, options, strings, variables, a command after a pipe.
fn command_line() -> bool {
    let line: Vec<char> = "ls -l \"a b\" $X | nosuchcmd x".chars().collect();
    let classes = input::classes(&line);
    let at = |s: &str| {
        let wanted: Vec<char> = s.chars().collect();
        let start = line.windows(wanted.len()).position(|w| w == wanted.as_slice()).unwrap_or(0);
        classes[start]
    };
    at("ls") == Class::Command
        && at("-l") == Class::Option
        && at("\"a b\"") == Class::Str
        && at("$X") == Class::Variable
        && at("nosuchcmd") == Class::Unknown
        && at(" x") == Class::Plain
}

/// Hostile input: every language, every line ends; long lines are cut at `MAX_SCAN`; control and raw bytes stay plain.
fn hostile() -> bool {
    let langs = [Lang::DerpScript, Lang::Shell, Lang::Ini, Lang::Json, Lang::Rust, Lang::C, Lang::Markdown];
    let mut long = String::from("\"");
    (0..MAX_SCAN * 3).for_each(|k| long.push(if k % 7 == 0 { '\\' } else { 'x' }));
    let glued = "\"'`*_[(/*//#$\\{\u{1b}[31m\u{F7FF}r#\"'\\u{";
    let escape = "\u{1b}[2J\u{1b}]0;title\u{7}";
    let samples = [long.as_str(), glued, escape, "/*", "r###\"", "```", "'", "\\"];
    let mut ok = true;
    for lang in langs {
        let mut state = State::default();
        let mut out = Vec::new();
        for sample in samples.iter().chain(samples.iter()) {
            let chars: Vec<char> = sample.chars().collect();
            classify(lang, &mut state, &chars, &mut out);
            ok &= out.len() == chars.len();
            ok &= out[chars.len().min(MAX_SCAN)..].iter().all(|&c| c == Class::Plain);
        }
    }
    // the command line with hostile input
    let chars: Vec<char> = glued.chars().collect();
    ok && input::classes(&chars).len() == chars.len()
}

pub fn selftest() -> bool {
    let names = lang_for("x/derpos.conf") == Lang::Ini
        && lang_for("A.DS") == Lang::DerpScript
        && lang_for("main.rs") == Lang::Rust
        && lang_for("readme") == Lang::Plain
        && super::file_class("pic.PNG", false, false) == Class::Image
        && super::file_class("run.ds", false, false) == Class::Executable;
    names && languages() && command_line() && hostile()
}
