//! The system's controls (BUTTON, STATIC, EDIT, LISTBOX) below the windows of a 16 bit program: those of the Windows
//! layer (`gui/native_children.rs`) behind small handles, and the functions that reach a control by its id.

use super::api::{Call, Far, Function, function};
use crate::gui::native;
use crate::gui::native_children::{self as children, control_kind};
use alloc::string::String;
use alloc::vec::Vec;

pub(super) const API: &[Function] = &[
    function("USER", 34, "ENABLEWINDOW", 4, enable_window),
    function("USER", 36, "GETWINDOWTEXT", 8, get_window_text),
    function("USER", 91, "GETDLGITEM", 4, get_item),
    function("USER", 92, "SETDLGITEMTEXT", 8, set_item_text),
    function("USER", 93, "GETDLGITEMTEXT", 10, get_item_text),
    function("USER", 94, "SETDLGITEMINT", 8, set_item_int),
    function("USER", 95, "GETDLGITEMINT", 10, get_item_int),
    function("USER", 96, "CHECKRADIOBUTTON", 8, check_radio),
    function("USER", 97, "CHECKDLGBUTTON", 6, check_button),
    function("USER", 98, "ISDLGBUTTONCHECKED", 4, is_checked),
    function("USER", 101, "SENDDLGITEMMESSAGE", 12, send_item),
];

/// Control handles are `CONTROL + n`.
const CONTROL: u16 = 0x1000;
/// Controls one program may have at once.
const CONTROLS: usize = 256;
/// The text one control holds.
const TEXT: usize = 1024;

/// A control: the window of the Windows layer it is in and its handle there.
pub(super) type Control = (u32, u64);

/// The Windows layer's handle of a control handle of the program.
pub(super) fn native_of(call: &Call, handle: u16) -> Option<Control> {
    let table = &call.process.win16.as_ref()?.windows.controls;
    let control = *table.get(handle.checked_sub(CONTROL)? as usize)?;
    // the window of a destroyed dialog takes its controls with it
    native::peek(control.0, |_| ()).map(|()| control)
}

/// The program's handle of the control with the Windows layer's handle `handle`.
pub(super) fn handle_of(windows: &super::user::Windows, handle: u64) -> u16 {
    windows.controls.iter().position(|c| c.1 == handle).map_or(0, |n| CONTROL + n as u16)
}

/// Creates a control in the window `parent`; the program's handle, or 0.
pub(super) fn create(
    call: &mut Call,
    parent: u32,
    class: &str,
    style: u32,
    id: u16,
    rect: (i32, i32, i32, i32),
    text: String,
) -> u16 {
    // a 16 bit program has no messages for the later controls
    let Some((kind, auto)) = control_kind(class, style as u64).filter(|k| k.0 <= children::LISTBOX) else { return 0 };
    let Some(win16) = call.process.win16.as_mut() else { return 0 };
    let table = &mut win16.windows.controls;
    // the places of controls whose window is gone are used again
    let free = table.iter().position(|c| native::peek(c.0, |_| ()).is_none());
    if free.is_none() && table.len() >= CONTROLS {
        return 0;
    }
    let made = native::add_child(parent, id as u64, kind, rect, text);
    if made == 0 {
        return 0;
    }
    children::set_child_style(made, auto, style);
    let n = match free {
        Some(n) => {
            table[n] = (parent, made);
            n
        }
        None => {
            table.push((parent, made));
            table.len() - 1
        }
    };
    CONTROL + n as u16
}

/// The control with id `id` in the window of the handle `dialog`.
fn item_of(call: &Call, dialog: u16, id: u16) -> Option<(u16, Control)> {
    let windows = &call.process.win16.as_ref()?.windows;
    let (window, _) = windows.window(dialog)?;
    let child = native::child_by_control(window, id as u64);
    let handle = handle_of(windows, child);
    (child != 0 && handle != 0).then_some((handle, (window, child)))
}

/// Writes `text` with a NUL into the program's buffer of `size` bytes; the length of what fitted.
fn put_text(call: &mut Call, buffer: Far, size: usize, text: &str) -> Option<u32> {
    if size == 0 {
        return Some(0);
    }
    let mut bytes: Vec<u8> = text.chars().map(|c| u8::try_from(c as u32).unwrap_or(b'?')).collect();
    bytes.truncate(size - 1);
    let length = bytes.len() as u32;
    bytes.push(0);
    call.write(buffer, &bytes)?;
    Some(length)
}

pub(super) fn text_of(call: &mut Call, at: Far) -> Option<String> {
    Some(call.text(at)?.chars().take(TEXT).collect())
}

/// The messages to a control, with the numbers of 16 bit Windows (`WM_USER` upwards).
pub(super) fn message(call: &mut Call, handle: u16, message: u16, wparam: u16, lparam: u32) -> Option<u32> {
    let Some((window, control)) = native_of(call, handle) else { return Some(0) };
    let list = children::children(window).iter().any(|(c, ..)| c.handle == control && c.kind == children::LISTBOX);
    let at = Far::from(lparam);
    Some(match message {
        // WM_SETTEXT, WM_GETTEXT, WM_GETTEXTLENGTH
        0x0C => {
            let text = text_of(call, at)?;
            children::set_child_text(control, text) as u32
        }
        0x0D => {
            let text = children::child_text(control).unwrap_or_default();
            put_text(call, at, wparam as usize, &text)?
        }
        0x0E => children::child_text(control).map_or(0, |t| t.chars().count() as u32),
        // LB_ADDSTRING, LB_INSERTSTRING (at -1: the end)
        0x401 | 0x402 if list => {
            let text = text_of(call, at)?;
            let place = if message == 0x401 || wparam == 0xFFFF { usize::MAX } else { wparam as usize };
            children::list_insert(control, place, text) as u32
        }
        // LB_RESETCONTENT, LB_SETCURSEL, LB_GETCURSEL, LB_GETCOUNT
        0x405 if list => children::child_message(control, 0x184, 0) as u32,
        0x407 if list => children::child_message(control, 0x186, wparam as u64) as u32,
        0x409 if list => children::child_message(control, 0x188, 0) as u32,
        0x40C if list => children::child_message(control, 0x18B, 0) as u32,
        // LB_GETTEXT, LB_GETTEXTLEN: the program asks for the length and brings the room
        0x40A | 0x40B if list => match children::list_text(control, wparam as usize) {
            Some(text) if message == 0x40A => put_text(call, at, TEXT + 1, &text)?,
            Some(text) => text.chars().count() as u32,
            None => 0xFFFF_FFFF,
        },
        // BM_GETCHECK, BM_SETCHECK
        0x400 => children::child_message(control, 0xF0, 0) as u32,
        0x401 => children::child_message(control, 0xF1, wparam as u64) as u32,
        _ => 0,
    })
}

/// SetWindowText, also of a control.
pub(super) fn set_text(call: &mut Call, handle: u16, text: String) -> Option<u32> {
    if let Some((_, control)) = native_of(call, handle) {
        children::set_child_text(control, text);
        native::touch();
    } else if let Some((id, _)) = call.process.win16.as_ref()?.windows.window(handle) {
        native::with(id, |w| w.title = text);
    }
    Some(0)
}

fn window_text(call: &mut Call, handle: u16) -> Option<String> {
    if let Some((_, control)) = native_of(call, handle) {
        return Some(children::child_text(control).unwrap_or_default());
    }
    let window = call.process.win16.as_ref()?.windows.window(handle);
    Some(window.and_then(|(id, _)| native::peek(id, |w| w.title.clone())).unwrap_or_default())
}

fn get_window_text(call: &mut Call) -> Option<u32> {
    let (size, buffer, handle) = (call.word(0)? as usize, call.far(2)?, call.word(6)?);
    let text = window_text(call, handle)?;
    put_text(call, buffer, size, &text)
}

fn enable_window(call: &mut Call) -> Option<u32> {
    let (enable, handle) = (call.word(0)? != 0, call.word(2)?);
    if let Some((_, control)) = native_of(call, handle) {
        let was = children::enable_child(control, enable).unwrap_or(false);
        return Some((!was) as u32);
    }
    let window = call.process.win16.as_ref()?.windows.window(handle);
    let was = window.and_then(|(id, _)| native::with(id, |w| core::mem::replace(&mut w.disabled, !enable)));
    Some(was.unwrap_or(false) as u32)
}

fn get_item(call: &mut Call) -> Option<u32> {
    let (id, dialog) = (call.word(0)?, call.word(2)?);
    Some(item_of(call, dialog, id).map_or(0, |i| i.0 as u32))
}

fn set_item_text(call: &mut Call) -> Option<u32> {
    let (at, id, dialog) = (call.far(0)?, call.word(4)?, call.word(6)?);
    let text = text_of(call, at)?;
    match item_of(call, dialog, id) {
        Some((handle, _)) => set_text(call, handle, text),
        None => Some(0),
    }
}

fn get_item_text(call: &mut Call) -> Option<u32> {
    let (size, buffer) = (call.word(0)? as usize, call.far(2)?);
    let (id, dialog) = (call.word(6)?, call.word(8)?);
    let text = match item_of(call, dialog, id) {
        Some((handle, _)) => window_text(call, handle)?,
        None => String::new(),
    };
    put_text(call, buffer, size, &text)
}

fn set_item_int(call: &mut Call) -> Option<u32> {
    let (signed, value, id, dialog) = (call.word(0)? != 0, call.word(2)?, call.word(4)?, call.word(6)?);
    let text = if signed { alloc::format!("{}", value as i16) } else { alloc::format!("{value}") };
    match item_of(call, dialog, id) {
        Some((handle, _)) => set_text(call, handle, text),
        None => Some(0),
    }
}

/// The number at the start of an edit field's text; None if it has none or it does not fit 16 bits.
fn number(text: &str, signed: bool) -> Option<u16> {
    let text = text.trim_start();
    let negative = signed && text.starts_with('-');
    let digits = text.get(negative as usize..)?;
    let end = digits.find(|c: char| !c.is_ascii_digit()).unwrap_or(digits.len());
    let value: i32 = digits[..end].parse().ok()?;
    let value = if negative { -value } else { value };
    let range = if signed { -32768..=32767 } else { 0..=65535 };
    range.contains(&value).then_some(value as u16)
}

fn get_item_int(call: &mut Call) -> Option<u32> {
    let (signed, translated) = (call.word(0)? != 0, call.far(2)?);
    let (id, dialog) = (call.word(6)?, call.word(8)?);
    let value = match item_of(call, dialog, id) {
        Some((handle, _)) => number(&window_text(call, handle)?, signed),
        None => None,
    };
    if translated != Far::default() {
        call.write(translated, &(value.is_some() as u16).to_le_bytes())?;
    }
    Some(value.unwrap_or(0) as u32)
}

/// Sets the check mark of the control with id `id`.
fn set_check(call: &mut Call, dialog: u16, id: u16, checked: bool) {
    if let Some((_, (_, control))) = item_of(call, dialog, id) {
        children::child_message(control, 0xF1, checked as u64);
        native::touch();
    }
}

fn check_button(call: &mut Call) -> Option<u32> {
    let (check, id, dialog) = (call.word(0)?, call.word(2)?, call.word(4)?);
    set_check(call, dialog, id, check != 0);
    Some(0)
}

fn check_radio(call: &mut Call) -> Option<u32> {
    let (chosen, last, first, dialog) = (call.word(0)?, call.word(2)?, call.word(4)?, call.word(6)?);
    let Some((window, _)) = call.process.win16.as_ref()?.windows.window(dialog) else { return Some(0) };
    let range = first as u64..=last as u64;
    for (child, ..) in children::children(window).iter().filter(|(c, ..)| range.contains(&c.control)) {
        children::child_message(child.handle, 0xF1, (child.control == chosen as u64) as u64);
    }
    native::touch();
    Some(0)
}

fn is_checked(call: &mut Call) -> Option<u32> {
    let (id, dialog) = (call.word(0)?, call.word(2)?);
    let item = item_of(call, dialog, id);
    Some(item.map_or(0, |(_, (_, control))| children::child_message(control, 0xF0, 0) as u32))
}

fn send_item(call: &mut Call) -> Option<u32> {
    let (lparam, wparam, message_number) = (call.long(0)?, call.word(4)?, call.word(6)?);
    let (id, dialog) = (call.word(8)?, call.word(10)?);
    match item_of(call, dialog, id) {
        Some((handle, _)) => message(call, handle, message_number, wparam, lparam),
        None => Some(0),
    }
}
