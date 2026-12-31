//! Keyboard navigation among the controls of a window, as the dialog manager does it (`IsDialogMessage`): Tab through
//! the tab stops, the arrows within a group, Enter and Escape for the default and the cancel button, and the
//! mnemonics (`&`). The controls are the kernel's, so the program only hands over its key messages.

use super::native::{Native, WM_KEYDOWN, WM_SYSCHAR, with};
use super::native_children::{BUTTON, CHECKBOX, Child, GROUP, RADIO, STATIC, click, note};
use super::native_common::{PROGRESS, STATUS};
use alloc::string::String;

const VK_TAB: u64 = 0x09;
const VK_RETURN: u64 = 0x0D;
const VK_ESCAPE: u64 = 0x1B;
const VK_LEFT: u64 = 0x25;
const VK_UP: u64 = 0x26;
const VK_RIGHT: u64 = 0x27;
const VK_DOWN: u64 = 0x28;
const IDOK: u64 = 1;
const IDCANCEL: u64 = 2;

/// The caption without its `&` marks and the place (in characters) of the mnemonic; `&&` is one `&`.
pub fn split_mnemonic(text: &str) -> (String, Option<usize>) {
    let mut shown = String::new();
    let (mut mark, mut at, mut after) = (None, 0, false);
    for c in text.chars() {
        if c == '&' && !after {
            after = true;
            continue;
        }
        if after && c != '&' && mark.is_none() {
            mark = Some(at);
        }
        after = false;
        shown.push(c);
        at += 1;
    }
    (shown, mark)
}

/// The key that picks a caption, in lower case.
pub fn mnemonic(text: &str) -> Option<char> {
    let (shown, mark) = split_mnemonic(text);
    shown.chars().nth(mark?).map(|c| c.to_ascii_lowercase())
}

/// Can the control take the focus?
fn focusable(c: &Child) -> bool {
    c.enabled && !c.common.hidden && !matches!(c.kind, STATIC | GROUP | PROGRESS | STATUS)
}

/// The place `steps` after `from` in a ring of `length`.
fn around(from: usize, steps: usize, length: usize, backwards: bool) -> usize {
    if backwards { (from + length - steps % length) % length } else { (from + steps) % length }
}

/// The tab stop after (or before) `from`; without `from` the first (or last) one.
pub fn next_tab(children: &[Child], from: Option<usize>, backwards: bool) -> Option<usize> {
    let length = children.len();
    if length == 0 {
        return None;
    }
    let start = from.filter(|&f| f < length).unwrap_or(if backwards { 0 } else { length - 1 });
    let mut places = (1..=length).map(|step| around(start, step, length, backwards));
    places.find(|&at| children[at].tabstop && focusable(&children[at]))
}

/// The control after (or before) `from` within its group: from the `WS_GROUP` before it up to the next one.
pub fn next_in_group(children: &[Child], from: usize, backwards: bool) -> Option<usize> {
    if from >= children.len() {
        return None;
    }
    let first = (0..=from).rev().find(|&i| children[i].group).unwrap_or(0);
    let end = (from + 1..children.len()).find(|&i| children[i].group).unwrap_or(children.len());
    let length = end - first;
    let mut places = (1..=length).map(|step| first + around(from - first, step, length, backwards));
    places.find(|&at| focusable(&children[at]))
}

fn focus(w: &mut Native, index: usize) {
    super::native_focus::set(w, Some(index));
    w.cues = true;
}

/// Can the user press the control: neither disabled nor hidden?
fn live(c: &Child) -> bool {
    c.enabled && !c.common.hidden
}

/// Presses the button with this id, or without such a button sends its command (`IDOK`, `IDCANCEL`).
fn command(w: &mut Native, id: u64) {
    match w.children.iter().position(|c| c.kind == BUTTON && c.control == id) {
        Some(at) if live(&w.children[at]) => click(w, at),
        Some(_) => {}
        None => note(w, 0, id, 0),
    }
}

fn enter(w: &mut Native) {
    let focused = w.focus.filter(|&f| w.children.get(f).is_some_and(|c| c.kind == BUTTON && live(c)));
    match focused.or_else(|| w.children.iter().position(|c| c.default)) {
        Some(at) if live(&w.children[at]) => click(w, at),
        Some(_) => {}
        None => command(w, IDOK),
    }
}

/// The arrows move among the buttons of a group; a radio button that is reached is chosen.
fn arrow(w: &mut Native, backwards: bool) -> bool {
    let button = |c: &Child| matches!(c.kind, BUTTON | CHECKBOX | RADIO);
    let Some(from) = w.focus.filter(|&f| w.children.get(f).is_some_and(button)) else { return false };
    let Some(to) = next_in_group(&w.children, from, backwards).filter(|&to| button(&w.children[to])) else {
        return true;
    };
    focus(w, to);
    if w.children[to].kind == RADIO && w.children[to].auto && to != from {
        click(w, to);
    }
    true
}

/// Alt and a letter: the button with that mnemonic is pressed; a label gives the focus to the control after it.
fn pick(w: &mut Native, key: char) -> bool {
    let key = key.to_ascii_lowercase();
    // the text of an edit field or a list is no caption
    let captioned = |c: &Child| matches!(c.kind, BUTTON | CHECKBOX | RADIO | STATIC | GROUP) && c.prefix;
    let found = w.children.iter().position(|c| live(c) && captioned(c) && mnemonic(&c.text) == Some(key));
    let Some(at) = found else { return false };
    match w.children[at].kind {
        BUTTON | CHECKBOX | RADIO => {
            focus(w, at);
            click(w, at);
        }
        _ => {
            if let Some(next) = next_tab(&w.children, Some(at), false) {
                focus(w, next);
            }
        }
    }
    true
}

/// A key message of a dialog; true if the navigation took it.
pub fn key(w: &mut Native, message: u32, wparam: u64, shift: bool) -> bool {
    if message == WM_SYSCHAR {
        return char::from_u32(wparam as u32).is_some_and(|c| pick(w, c));
    }
    if message != WM_KEYDOWN {
        return false;
    }
    match wparam {
        VK_TAB => {
            if let Some(next) = next_tab(&w.children, w.focus, shift) {
                focus(w, next);
            }
        }
        VK_LEFT | VK_UP => return arrow(w, true),
        VK_RIGHT | VK_DOWN => return arrow(w, false),
        VK_RETURN => enter(w),
        VK_ESCAPE => command(w, IDCANCEL),
        _ => return false,
    }
    true
}

/// `DM_GETDEFID`: the id of the default button with `DC_HASDEFID` above it, 0 without one.
pub fn default_id(id: u32) -> u64 {
    let find = |w: &Native| w.children.iter().find(|c| c.default).map(|c| 0x534B_0000 | c.control & 0xFFFF);
    super::native::peek(id, find).flatten().unwrap_or(0)
}

/// `DM_SETDEFID`: the push button with this id is the default one now, the others are not.
pub fn set_default(id: u32, control: u64) {
    with(id, |w| {
        w.children
            .iter_mut()
            .filter(|c| c.kind == BUTTON)
            .for_each(|c| c.default = c.control & 0xFFFF == control & 0xFFFF)
    });
}

/// `key` for the window `id`.
pub fn window_key(id: u32, message: u32, wparam: u64, shift: bool) -> bool {
    with(id, |w| key(w, message, wparam, shift)).unwrap_or(false)
}

/// Checks of the mnemonics and the order of tab stops and groups, for `selftest`.
pub fn selftest() -> bool {
    let child = |group, tabstop, enabled| Child {
        handle: 0,
        control: 0,
        kind: RADIO,
        checked: false,
        rect: (0, 0, 0, 0),
        text: String::new(),
        auto: false,
        group,
        tabstop,
        enabled,
        default: false,
        prefix: true,
        items: alloc::vec::Vec::new(),
        selected: None,
        top: 0,
        common: Default::default(),
    };
    // a tab stop, then a group of three whose middle one is disabled
    let c = [child(true, true, true), child(true, true, true), child(false, false, false), child(false, false, true)];
    split_mnemonic("&Save && close") == (String::from("Save & close"), Some(0))
        && mnemonic("E&xit") == Some('x')
        && mnemonic("A && B").is_none()
        && mnemonic("end&").is_none()
        && next_tab(&c, None, false) == Some(0)
        && next_tab(&c, Some(0), false) == Some(1)
        && next_tab(&c, Some(1), false) == Some(0)
        && next_tab(&c, None, true) == Some(1)
        && next_tab(&[], None, false).is_none()
        && next_in_group(&c, 1, false) == Some(3)
        && next_in_group(&c, 3, false) == Some(1)
        && next_in_group(&c, 1, true) == Some(3)
        && next_in_group(&c, 0, false) == Some(0)
        && next_in_group(&c, 9, false).is_none()
}
