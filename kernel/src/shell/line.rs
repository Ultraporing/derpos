//! The shell's line editor: the prompt, keys of the caller's console, the command history (one per console).

use super::{complete, serve_background};
use crate::console::{self, BLACK, LIGHT_GREEN, LIGHT_GREY, SLOTS};
use crate::files::Files;
use crate::highlight::input::show_change;
use crate::sync::Mutex;
use crate::{input, print, process, text};
use alloc::string::String;
use alloc::vec::Vec;

/// Console input and background programs' requests wake the idle shell; a lost wake-up costs at most this long.
const IDLE_TICKS: u64 = crate::cpu::TIMER_HZ / 4;

/// The prompt of the shell, green on the text console.
pub fn prompt() {
    console::set_color(LIGHT_GREEN, BLACK);
    print!("derp> ");
    console::set_color(LIGHT_GREY, BLACK);
}

fn read_char(files: &mut Files) -> char {
    let vt = crate::task::console();
    loop {
        if super::mux::closing() {
            return '\x03'; // the pane is closed: the line is given up and its shell ends
        }
        let seen = process::background_events();
        // the keys of autorun.txt are typed on console 1
        let scripted = if vt == 0 { input::script::next() } else { None };
        if let Some(c) = scripted.or_else(|| input::next_char(input::console_target())) {
            return c;
        }
        serve_background(files);
        super::deskterm::serve(files); // a desktop terminal lets go of a volume the explorer wants read-write
        crate::session::duress::finish(files); // a wipe on another console: this one lets its volumes go too
        crate::irq::sleep_unless(process::background_key(), IDLE_TICKS, || process::background_events() != seen);
    }
}

static HISTORY: Mutex<[Vec<String>; SLOTS]> = Mutex::new([const { Vec::new() }; SLOTS]);

fn mine(all: &mut [Vec<String>; SLOTS]) -> &mut Vec<String> {
    &mut all[(crate::task::console() as usize).min(SLOTS - 1)]
}

/// Remembers a command line (not an empty one, not the same twice in a row) in the history of the caller's console.
pub fn remember(line: &str) {
    if line.trim().is_empty() {
        return;
    }
    let mut all = HISTORY.lock();
    let history = mine(&mut all);
    if history.last().map(String::as_str) != Some(line) {
        history.push(String::from(line));
        if history.len() > 50 {
            history.remove(0);
        }
    }
}

/// Forgets every remembered command line of every console (the duress wipe).
pub fn forget_history() {
    HISTORY.lock().iter_mut().for_each(Vec::clear);
}

/// Forgets the history of the caller's screen (a mux pane that starts on a slot used before).
pub fn forget_mine() {
    mine(&mut HISTORY.lock()).clear();
}

/// The command `back` steps ago (1 is the last).
pub fn recall(back: usize) -> Option<String> {
    let mut all = HISTORY.lock();
    let history = mine(&mut all);
    back.checked_sub(1).and_then(|n| history.len().checked_sub(n + 1)).map(|i| history[i].clone())
}

/// Shows `new` in place of what is typed so far.
pub fn replace_line(line: &mut String, new: &str) {
    while !line.is_empty() {
        console::erase(text::erase_char(line));
    }
    for c in new.chars() {
        text::type_char(line, c);
    }
    show_change("", line);
}

/// The answer to a question that only the person at the machine may give: what was typed before the question is
/// thrown away, and only keys of a keyboard or the serial line count (never autorun.txt, nothing DerpOS types
/// itself). None: given up with Ctrl+C.
pub(super) fn read_answer() -> Option<String> {
    let target = input::console_target();
    let mut line = String::new();
    // an answer cut off at the limit is not the one that was typed
    let mut too_long = false;
    loop {
        let seen = process::background_events();
        let Some(c) = input::next_typed_by_user(target) else {
            crate::irq::sleep_unless(process::background_key(), IDLE_TICKS, || process::background_events() != seen);
            continue;
        };
        match c {
            '\r' | '\n' => break,
            '\x03' => return None,
            '\x08' | '\x7F' => {
                let old = line.clone();
                text::erase_char(&mut line);
                show_change(&old, &line);
            }
            c if line.len() < 16 => {
                let old = line.clone();
                if text::type_char(&mut line, c) {
                    show_change(&old, &line);
                }
            }
            _ => too_long = true,
        }
    }
    console::put('\n');
    Some(if too_long { String::new() } else { line })
}

pub(super) fn read_line(files: &mut Files) -> String {
    let mut line = String::new();
    // while browsing the history: the number of steps back
    let mut back = 0;
    let mut tabbed = false; // the key before was a Tab: a second one lists the choices
    loop {
        let c = read_char(files);
        if c == '\t' {
            complete::tab(&mut line, tabbed, files, console::cols());
            tabbed = true;
            continue;
        }
        tabbed = false;
        match c {
            text::UP => {
                if let Some(old) = recall(back + 1) {
                    back += 1;
                    replace_line(&mut line, &old);
                }
            }
            text::DOWN => {
                if back > 0 {
                    back -= 1;
                    replace_line(&mut line, &recall(back).unwrap_or_default());
                }
            }
            '\r' | '\n' => break,
            // Ctrl+C gives up the line
            '\x03' => {
                console::put('^');
                console::put('C');
                line.clear();
                break;
            }
            '\x08' | '\x7F' => {
                let old = line.clone();
                text::erase_char(&mut line);
                show_change(&old, &line);
            }
            c => {
                let old = line.clone();
                if text::type_char(&mut line, c) {
                    show_change(&old, &line);
                }
            }
        }
    }
    console::put('\n');
    remember(&line);
    line
}
