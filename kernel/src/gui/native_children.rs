//! The controls of a program's window (classes BUTTON, STATIC and EDIT): drawn by the desktop, changed by the
//! program's messages and by the user's keys and clicks.

use super::native::{Event, WM_COMMAND, near, with};
use alloc::string::String;
use alloc::vec::Vec;

/// A control inside a window (class BUTTON or STATIC): the desktop draws it, a click on a button sends WM_COMMAND.
pub struct Child {
    pub handle: u64,
    pub control: u64, // the id the program gave it (the menu argument of CreateWindowEx)
    pub kind: u8,     // 0 static text, 1 button, 2 edit, 3 check box
    pub checked: bool,
    pub rect: (i32, i32, i32, i32), // x, y, width, height
    pub text: String,
}

/// Handles of controls: this plus the window id times 256 plus the index.
pub const CHILD_BASE: u64 = 0x4000_0000;

pub fn add_child(id: u32, control: u64, kind: u8, rect: (i32, i32, i32, i32), text: String) -> u64 {
    with(id, |w| {
        if w.children.len() >= 255 {
            return 0;
        }
        let handle = CHILD_BASE + id as u64 * 256 + w.children.len() as u64;
        let rect = (near(rect.0), near(rect.1), near(rect.2), near(rect.3));
        w.children.push(Child { handle, control, kind, checked: false, rect, text });
        handle
    })
    .unwrap_or(0)
}

pub fn set_child_text(handle: u64, text: String) -> bool {
    let (id, index) = (((handle - CHILD_BASE) / 256) as u32, ((handle - CHILD_BASE) % 256) as usize);
    with(id, |w| w.children.get_mut(index).map(|c| c.text = text).is_some()).unwrap_or(false)
}

pub fn child_text(handle: u64) -> Option<String> {
    let (id, index) = (((handle - CHILD_BASE) / 256) as u32, ((handle - CHILD_BASE) % 256) as usize);
    with(id, |w| w.children.get(index).map(|c| c.text.clone())).flatten()
}

/// A key for the window: an edit that has the focus takes it (text, backspace) and tells the parent with EN_CHANGE.
pub fn key(id: u32, c: char) -> bool {
    with(id, |w| {
        let Some(index) = w.focus else { return false };
        let Some(child) = w.children.get_mut(index).filter(|c| c.kind == 2) else { return false };
        match c {
            '\x08' => {
                child.text.pop();
            }
            c if !c.is_control() && child.text.len() < 1024 => child.text.push(c),
            _ => return matches!(c, '\r' | '\n' | '\t' | '\x08'),
        }
        let note = 0x300u64 << 16 | child.control & 0xFFFF;
        let handle = child.handle;
        if w.events.len() < 256 {
            w.events.push_back(Event { message: WM_COMMAND, wparam: note, lparam: handle });
        }
        true
    })
    .unwrap_or(false)
}

/// A program moves or resizes one of its controls.
pub fn set_child_rect(handle: u64, position: Option<(i32, i32)>, size: Option<(i32, i32)>) {
    let (id, index) = (((handle - CHILD_BASE) / 256) as u32, ((handle - CHILD_BASE) % 256) as usize);
    with(id, |w| {
        let Some(child) = w.children.get_mut(index) else { return };
        if let Some((x, y)) = position {
            (child.rect.0, child.rect.1) = (near(x), near(y));
        }
        if let Some((width, height)) = size {
            (child.rect.2, child.rect.3) = (near(width).max(1), near(height).max(1));
        }
    });
}

/// BM_GETCHECK (0xF0) and BM_SETCHECK (0xF1) of a check box; other messages are not understood.
pub fn child_message(handle: u64, message: u32, wparam: u64) -> u64 {
    let (id, index) = (((handle - CHILD_BASE) / 256) as u32, ((handle - CHILD_BASE) % 256) as usize);
    with(id, |w| {
        let Some(child) = w.children.get_mut(index) else { return 0 };
        match message {
            0xF0 => child.checked as u64,
            0xF1 => {
                child.checked = wparam != 0;
                0
            }
            _ => 0,
        }
    })
    .unwrap_or(0)
}

pub fn child_by_control(id: u32, control: u64) -> u64 {
    with(id, |w| w.children.iter().find(|c| c.control == control).map_or(0, |c| c.handle)).unwrap_or(0)
}

/// Controls to draw: rectangle, text, kind, pressed or focused
pub fn children(id: u32) -> Vec<((i32, i32, i32, i32), String, u8, bool, bool)> {
    super::native::peek(id, |w| {
        w.children
            .iter()
            .enumerate()
            .map(|(i, c)| (c.rect, c.text.clone(), c.kind, w.pressed == Some(i) || w.focus == Some(i), c.checked))
            .collect()
    })
    .unwrap_or_default()
}
