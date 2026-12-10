//! Syntax highlighting and colored output (docs/highlight.md). A tokenizer per language gives every character of a
//! line a `Class`; a theme turns classes into colors. Lines are classified one at a time with a small `State`
//! carried to the next line (block comments, strings that go on, Markdown code fences), and at most `MAX_SCAN`
//! characters of a line are looked at: a hostile file costs a bounded amount of work per line, and nothing of its
//! text ever becomes a control sequence (colors are console state, never bytes in the text).

mod clike;
mod data;
pub mod input;
mod markdown;
pub mod out;
mod selftest;
mod shellish;
mod theme;

pub use selftest::selftest;
pub use theme::{PALETTE, THEMES, color, color_on_light, configure, enabled, palette_index};

use alloc::vec::Vec;

/// Characters of one line that are classified; the rest of a longer line stays plain.
pub const MAX_SCAN: usize = 4096;

/// What a piece of text is; the theme gives each its color.
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Class {
    Plain,
    Comment,
    Keyword,
    Type,
    Str,
    Number,
    Constant,
    Function,
    Preproc,
    Variable,
    Option,
    Command,
    Unknown,
    Heading,
    Key,
    Section,
    Emphasis,
    Code,
    Link,
    Match,
    Directory,
    Executable,
    Archive,
    Image,
    Symlink,
}

/// The languages there are tokenizers for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lang {
    Plain,
    DerpScript,
    Shell,
    Ini,
    Json,
    Rust,
    C,
    Markdown,
}

/// What a line leaves for the next one.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct State {
    kind: u8,
    /// Depth of nested block comments, the open quote, or the `#` count of a Rust raw string.
    n: u8,
}

const NORMAL: u8 = 0;
const BLOCK_COMMENT: u8 = 1;
const STRING: u8 = 2;
const RAW_STRING: u8 = 3;
const FENCE: u8 = 4;

/// The extension of a name, lower case, without the dot (`""` if none).
pub fn extension(name: &str) -> alloc::string::String {
    let base = name.rsplit('/').next().unwrap_or(name);
    match base.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && ext.len() <= 10 => ext.to_ascii_lowercase(),
        _ => alloc::string::String::new(),
    }
}

/// The language of a file, by its name.
pub fn lang_for(name: &str) -> Lang {
    let base = name.rsplit('/').next().unwrap_or(name).to_ascii_lowercase();
    if base == "derpos.conf" || base == ".gitconfig" {
        return Lang::Ini;
    }
    match extension(name).as_str() {
        "ds" => Lang::DerpScript,
        "sh" | "bash" | "zsh" => Lang::Shell,
        "ini" | "conf" | "cfg" | "inf" | "toml" | "desktop" | "service" => Lang::Ini,
        "json" => Lang::Json,
        "rs" => Lang::Rust,
        "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" => Lang::C,
        "md" | "markdown" => Lang::Markdown,
        _ => Lang::Plain,
    }
}

/// Gives each character of `line` its class in `out` (cleared first, one entry per character) and carries `state`
/// to the next line. Only the first `MAX_SCAN` characters are looked at.
pub fn classify(lang: Lang, state: &mut State, line: &[char], out: &mut Vec<Class>) {
    out.clear();
    out.resize(line.len(), Class::Plain);
    let n = line.len().min(MAX_SCAN);
    let (line, classes) = (&line[..n], &mut out[..n]);
    match lang {
        Lang::Plain => {}
        Lang::DerpScript => shellish::derpscript(line, classes),
        Lang::Shell => shellish::shell(state, line, classes, None),
        Lang::Ini => data::ini(line, classes),
        Lang::Json => data::json(state, line, classes),
        Lang::Rust => clike::line(&clike::RUST, state, line, classes),
        Lang::C => clike::line(&clike::C, state, line, classes),
        Lang::Markdown => markdown::line(state, line, classes),
    }
}

/// The classes of a whole text, line by line (`'\n'` ends a line and stays plain).
pub fn classify_text(lang: Lang, text: &[char]) -> Vec<Class> {
    let (mut all, mut state, mut line) = (Vec::with_capacity(text.len()), State::default(), Vec::new());
    for part in text.split(|&c| c == '\n') {
        classify(lang, &mut state, part, &mut line);
        all.extend_from_slice(&line);
        all.push(Class::Plain);
    }
    all.truncate(text.len());
    all
}

/// The classes of the lines `first..first + count` of a text held as lines (the lines before are classified only
/// for their state). Empty for `Lang::Plain`.
pub fn classes_from(lang: Lang, lines: &[Vec<char>], first: usize, count: usize) -> Vec<Vec<Class>> {
    if lang == Lang::Plain {
        return Vec::new();
    }
    let (mut state, mut scratch) = (State::default(), Vec::new());
    for line in lines.iter().take(first) {
        classify(lang, &mut state, line, &mut scratch);
    }
    let mut out = Vec::new();
    for line in lines.iter().skip(first).take(count) {
        classify(lang, &mut state, line, &mut scratch);
        out.push(scratch.clone());
    }
    out
}

/// Classes of a file listing entry, by kind and name: what `ls` colors.
pub fn file_class(name: &str, directory: bool, link: bool) -> Class {
    if directory {
        return Class::Directory;
    }
    if link {
        return Class::Symlink;
    }
    match extension(name).as_str() {
        "ds" | "sh" | "exe" | "com" | "bat" | "elf" | "efi" => Class::Executable,
        "zip" | "tar" | "gz" | "tgz" | "xz" | "bz2" | "7z" | "rar" | "zst" | "cab" | "iso" | "img" | "lz" | "lzma" => {
            Class::Archive
        }
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "ico" | "webp" | "ppm" | "pgm" | "tga" | "svg" => Class::Image,
        _ => Class::Plain,
    }
}
