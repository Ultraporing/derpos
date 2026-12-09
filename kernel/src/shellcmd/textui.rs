//! What `edit`, `less` and `more` share: a full-screen text user interface on the text console. The console has no
//! cursor addressing for programs, so every change draws the whole screen again (a body, an inverse status line and a
//! line for messages and questions) and then puts the cursor where it belongs (`console::goto`). A desktop terminal
//! has no cursor addressing: these programs need the text console there (`available`).

use crate::{console, input, print, println, script, task, text};
use alloc::string::String;
use alloc::vec::Vec;

/// A tab stop is every four columns.
const TAB: usize = 4;

/// The screen is at least this big for these programs.
const MIN_ROWS: usize = 5;
const MIN_COLS: usize = 20;

/// Rows and columns, or false (with a message) where there is no text console to draw on.
pub fn available(name: &str) -> Option<(usize, usize)> {
    let (rows, cols) = (console::rows(), console::cols());
    if console::capturing() {
        println!(
            "{name}: needs the text console (the desktop terminal has no cursor addressing); leave the desktop first"
        );
    } else if rows < MIN_ROWS || cols < MIN_COLS {
        println!("{name}: the screen is too small");
    } else {
        return Some((rows, cols));
    }
    script::fail();
    None
}

/// What is shown for a character: control characters and raw bytes of non-UTF-8 files never act on the screen.
pub fn safe(c: char) -> char {
    if c.is_control() || (0xF700..=0xF7FF).contains(&(c as u32)) { '\u{FFFD}' } else { c }
}

/// The column after `c` when it starts at `column`.
pub fn advance(column: usize, c: char) -> usize {
    if c == '\t' { column + TAB - column % TAB } else { column + text::cells(safe(c)) }
}

/// The column of the character with index `upto` in `line`.
pub fn column(line: &[char], upto: usize) -> usize {
    line.iter().take(upto).fold(0, |column, &c| advance(column, c))
}

/// The columns `from..from + width` of a line, tabs as spaces.
pub fn window(line: &[char], from: usize, width: usize) -> String {
    let (mut out, mut column) = (String::new(), 0);
    for &c in line {
        let start = column;
        column = advance(column, c);
        if column > from + width {
            break;
        }
        if start < from {
            out.extend(core::iter::repeat_n(' ', column.saturating_sub(from))); // a wide character cut in two
        } else if c == '\t' {
            out.extend(core::iter::repeat_n(' ', column - start));
        } else {
            out.push(safe(c));
        }
    }
    out
}

/// `text` cut to `width` columns (a plain text without tabs) and filled with spaces up to there.
pub fn fit(text: &str, width: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = window(&chars, 0, width);
    let used = text::columns(&out);
    out.extend(core::iter::repeat_n(' ', width.saturating_sub(used)));
    out
}

/// Draws the whole screen: `body` rows (one less than the room are used by the caller), the inverse `status` line,
/// the `bottom` line, and puts the cursor at `cursor` (column, row).
pub fn paint(body: &[String], status: &str, bottom: &str, cursor: (usize, usize)) {
    let cols = console::cols();
    let mut out = String::new();
    for row in body {
        out += row;
        out.push('\n');
    }
    console::set_color(console::LIGHT_GREY, console::BLACK);
    console::CONSOLE.lock().clear();
    print!("{out}");
    console::set_color(console::BLACK, console::LIGHT_GREY);
    print!("{}", fit(status, cols - 1));
    console::set_color(console::LIGHT_GREY, console::BLACK);
    print!("\n{}", fit(bottom, cols - 1));
    console::goto(cursor.0, cursor.1);
}

/// Back to the shell: a clean screen in the normal colors.
pub fn leave() {
    console::set_color(console::LIGHT_GREY, console::BLACK);
    console::CONSOLE.lock().clear();
}

/// The next key; waits for it. Ctrl+C is left to the program (it is a key like the others here).
pub fn key() -> char {
    loop {
        if let Some(c) = input::next_char(input::Target::CONSOLE) {
            return c;
        }
        task::sleep(1);
    }
}

/// A line typed at the bottom of the screen. `draw` paints the screen with the given bottom line (the cursor goes
/// to its end: `end_of_bottom`). Enter ends it with the text, Esc or Ctrl+C with `None`.
pub fn ask(label: &str, initial: &str, draw: &mut dyn FnMut(&str)) -> Option<String> {
    let mut answer = String::from(initial);
    loop {
        draw(&alloc::format!("{label}{answer}"));
        match key() {
            '\r' | '\n' => return Some(answer),
            '\x1b' | '\x03' | '\x07' => return None,
            '\x08' | '\x7F' => {
                text::erase_char(&mut answer);
            }
            '\x15' => answer.clear(), // Ctrl+U
            c => {
                text::type_char(&mut answer, c);
            }
        }
    }
}

/// The column of the cursor after the bottom line.
pub fn end_of_bottom(bottom: &str) -> usize {
    text::columns(bottom).min(console::cols().saturating_sub(2))
}

/// Finds `needle` in `line` from character index `from` on.
pub fn find_in(line: &[char], needle: &[char], from: usize) -> Option<usize> {
    if needle.is_empty() || line.len() < needle.len() {
        return None;
    }
    (from..=line.len() - needle.len()).find(|&at| line[at..at + needle.len()] == *needle)
}
