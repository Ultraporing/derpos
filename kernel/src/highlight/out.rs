//! Colored output of the shell commands: `ls` by kind of entry, `cat` by file type, `grep` matches. Colors only
//! when the output goes to the screen (`console::to_screen`) and colors are wanted (`enabled`); into a pipe or a
//! file the very same text goes plain.

use super::{Class, MAX_SCAN, color, enabled, lang_for};
use crate::{console, print, println};
use alloc::string::String;
use alloc::vec::Vec;

/// Colors for the output of the running command?
pub fn active() -> bool {
    enabled() && console::to_screen()
}

/// Prints characters with their classes (as many classes as characters; missing ones are plain).
pub fn print_classes(chars: &[char], classes: &[Class]) {
    let class = |k: usize| classes.get(k).copied().unwrap_or(Class::Plain);
    console::print_colored(chars.iter().enumerate().map(|(k, &c)| (c, color(class(k)))));
}

/// One line of `ls`: `prefix`, the name in the color of its kind, `suffix`.
pub fn ls_entry(prefix: &str, name: &str, class: Class, suffix: &str, colors: bool) {
    if !colors || class == Class::Plain {
        println!("{prefix}{name}{suffix}");
        return;
    }
    print!("{prefix}");
    console::print_colored(name.chars().map(|c| (c, color(class))));
    println!("{suffix}");
}

/// `cat`: the text of a file, control characters left out; highlighted by the file's type on the screen.
pub fn cat(path: &str, data: &[u8]) {
    let text = String::from_utf8_lossy(data);
    let chars: Vec<char> = text.chars().filter(|&c| c == '\n' || !c.is_control()).collect();
    let lang = lang_for(path);
    if lang == super::Lang::Plain || !active() {
        chars.iter().for_each(|&c| console::put(c));
    } else {
        print_classes(&chars, &super::classify_text(lang, &chars));
    }
    if data.last().is_some_and(|&b| b != b'\n') {
        print!("\n");
    }
}

/// Where `needle` is in `line` (characters compared one by one, `fold`: without case), marked as `Match`.
fn mark_matches(line: &[char], needle: &[char], fold: bool, out: &mut [Class]) {
    let same = |a: char, b: char| a == b || (fold && a.to_lowercase().eq(b.to_lowercase()));
    let end = line.len().min(MAX_SCAN);
    let mut at = 0;
    while !needle.is_empty() && at + needle.len() <= end {
        if needle.iter().enumerate().all(|(k, &n)| same(line[at + k], n)) {
            out[at..at + needle.len()].fill(Class::Match);
            at += needle.len();
        } else {
            at += 1;
        }
    }
}

/// The output of a filter at the end of a pipeline: `grep` shows its matches in color on the screen (not with
/// `-v` or `-c`, which show no matches); everything else is printed as it is.
pub fn print_filtered(command: &str, args: &str, text: &str, collected: bool) {
    if command != "grep" || collected || !active() {
        print!("{text}");
        return;
    }
    let words = crate::pipe::words(args);
    let flags: Vec<&String> = words.iter().take_while(|w| w.starts_with('-') && w.len() > 1).collect();
    let has = |f: char| flags.iter().any(|w| w[1..].contains(f));
    let Some(pattern) = words.get(flags.len()) else {
        print!("{text}");
        return;
    };
    if has('v') || has('c') {
        print!("{text}");
        return;
    }
    let needle: Vec<char> = pattern.chars().collect();
    let mut classes = Vec::new();
    for line in text.split_inclusive('\n') {
        let chars: Vec<char> = line.chars().collect();
        classes.clear();
        classes.resize(chars.len(), Class::Plain);
        mark_matches(&chars, &needle, has('i'), &mut classes);
        print_classes(&chars, &classes);
    }
}
