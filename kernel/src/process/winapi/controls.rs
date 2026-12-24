//! The controls of the system (classes BUTTON, STATIC, EDIT and LISTBOX): created as children of a program's window
//! and drawn by the desktop (gui/native_children.rs).

use super::*;
use crate::gui::native;
use crate::gui::native_children::{self as children, BUTTON, CHECKBOX, EDIT, GROUP, LISTBOX, RADIO, STATIC};

const LB_ERR: u64 = u64::MAX;

/// Kind and whether it is an automatic radio button, by class and style.
fn kind(class: &str, style: u64) -> Option<(u8, bool)> {
    Some(match class {
        "button" => match style & 0xF {
            2 | 3 | 5 | 6 => (CHECKBOX, false),
            4 => (RADIO, false),
            9 => (RADIO, true),
            7 => (GROUP, false),
            _ => (BUTTON, false),
        },
        "static" => (STATIC, false),
        "edit" => (EDIT, false),
        "listbox" => (LISTBOX, false),
        _ => return None,
    })
}

/// `CreateWindowExW` of a control class below a window; None if the class is not one of the system's.
pub(super) fn create(p: &mut Process, rsp: u64, a: [u64; 4], class: &str, parent: u32) -> Option<Done> {
    let (kind, auto) = kind(class, a[3])?;
    let (x, y) = (a_stack(p, rsp, 0), a_stack(p, rsp, 1));
    let (width, height) = (a_stack(p, rsp, 2), a_stack(p, rsp, 3));
    let text = if a[2] != 0 { p.wide(a[2], 256).unwrap_or_default() } else { String::new() };
    let control = p.stack_argument(rsp, 5);
    let handle = native::add_child(parent, control, kind, (x, y, width.max(1), height.max(1)), text);
    if handle == 0 {
        p.set_error(1400);
    } else {
        children::set_child_style(handle, auto, a[3] as u32);
    }
    Some(Done::Return(handle))
}

/// `SendMessage` to a control; the messages that carry text move it here.
fn message(p: &mut Process, handle: u64, message: u32, wparam: u64, lparam: u64) -> u64 {
    match message {
        // LB_ADDSTRING, LB_INSERTSTRING (at -1: the end)
        0x180 | 0x181 => {
            let Some(text) = p.wide(lparam, 128) else { return LB_ERR };
            let at = if message == 0x180 || wparam as u32 == u32::MAX { usize::MAX } else { wparam as u32 as usize };
            children::list_insert(handle, at, text)
        }
        // LB_GETTEXT: the program says how long with LB_GETTEXTLEN and brings the room
        0x189 | 0x18A => {
            let Some(text) = children::list_text(handle, wparam as u32 as usize) else { return LB_ERR };
            let units = text.encode_utf16().count() as u64;
            if message == 0x189 {
                p.put_wide(lparam, units + 1, &text);
            }
            units
        }
        // WM_GETDLGCODE: what kind of control the dialog's keys meet
        0x87 => children::dialog_code(handle),
        _ => children::child_message(handle, message, wparam),
    }
}

/// CheckRadioButton(window, first, last, checked)
fn check_radio_button(p: &Process, [window, first, last, checked]: [u64; 4]) -> bool {
    let Some(id) = window_of(p, window) else { return false };
    let range = first as u32..=last as u32;
    let handles: Vec<(u64, u64)> = children::children(id)
        .into_iter()
        .filter(|(c, ..)| range.contains(&(c.control as u32)))
        .map(|(c, ..)| (c.handle, c.control))
        .collect();
    for (handle, control) in handles {
        children::child_message(handle, 0xF1, (control as u32 == checked as u32) as u64);
    }
    true
}

pub(super) fn call(p: &mut Process, _rsp: u64, name: &str, a: [u64; 4]) -> Done {
    let result = match name {
        "SendMessageW" => match control_of(p, a[0]) {
            Some(handle) => message(p, handle, a[1] as u32, a[2], a[3]),
            None => return Done::Next,
        },
        "IsDlgButtonChecked" | "CheckDlgButton" => {
            let handle = window_of(p, a[0]).map_or(0, |id| native::child_by_control(id, a[1]));
            match (handle, name) {
                (0, _) => 0,
                (_, "CheckDlgButton") => {
                    children::child_message(handle, 0xF1, a[2]);
                    1
                }
                _ => children::child_message(handle, 0xF0, 0),
            }
        }
        "CheckRadioButton" => check_radio_button(p, a) as u64,
        "GetDlgItem" => window_of(p, a[0]).map_or(0, |id| native::child_by_control(id, a[1])),
        "GetDlgCtrlID" => match control_of(p, a[0]) {
            Some(handle) => {
                let id = ((handle - children::CHILD_BASE) / 256) as u32;
                let found = children::children(id).into_iter().find(|(c, ..)| c.handle == handle);
                found.map_or(0, |(c, ..)| c.control)
            }
            None => 0,
        },
        _ => return Done::Next,
    };
    Done::Return(result)
}
