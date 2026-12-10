//! The command line in color while it is typed: a command the shell knows, one it does not know, strings,
//! variables and options. Every change of the line goes through `show_change`, which echoes exactly what the plain
//! line editor echoed (the same characters and backspaces reach the serial port); colors that change for what is
//! already on the screen (`l` is unknown, `ls` is known) are drawn again in place (`console::repaint_tail`).
//! The line has at most 200 characters, so classifying it twice per key costs next to nothing. A desktop terminal
//! has no cursor addressing: its command line stays plain.

use super::shellish::{Mode, words};
use super::{Class, State, color, enabled};
use crate::{console, text};
use alloc::string::String;
use alloc::vec::Vec;

/// A command of the shell, a script (`name.ds`) or a path to one.
fn known(word: &[char]) -> bool {
    let name: String = word.iter().collect();
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".ds")
        || name.starts_with("./")
        || name.starts_with('/')
        || crate::shell::COMMANDS.contains(&name.as_str())
        || crate::shell::UNLISTED.contains(&name.as_str())
}

/// The classes of a command line.
pub fn classes(line: &[char]) -> Vec<Class> {
    let mut out = alloc::vec![Class::Plain; line.len()];
    let mut state = State::default();
    words(&Mode { ds: true, known: Some(&known) }, &mut state, line, &mut out);
    out
}

/// Shows the line `new` where `old` is shown: back to the part both share, then the rest; with colors, the shared
/// part is drawn again where its color changed.
pub fn show_change(old: &str, new: &str) {
    let (old_chars, new_chars): (Vec<char>, Vec<char>) = (old.chars().collect(), new.chars().collect());
    let mut shown = String::from(old);
    let same = old_chars.iter().zip(&new_chars).take_while(|(a, b)| a == b).count();
    while shown.chars().count() > same {
        console::erase(text::erase_char(&mut shown));
    }
    let common = shown.chars().count();
    if !enabled() || console::capturing() || !console::to_screen() {
        new_chars[common..].iter().for_each(|&c| console::put(c));
        return;
    }
    let (before, after) = (classes(&old_chars), classes(&new_chars));
    if let Some(first) = (0..common).find(|&k| before[k] != after[k]) {
        let items: Vec<(char, u32)> = (first..common).map(|k| (new_chars[k], color(after[k]))).collect();
        console::repaint_tail(&items);
    }
    console::print_colored((common..new_chars.len()).map(|k| (new_chars[k], color(after[k]))));
}
