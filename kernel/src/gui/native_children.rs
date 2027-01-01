//! The controls of a program's window (classes BUTTON, STATIC, EDIT and LISTBOX; the others are in native_common.rs):
//! drawn by the desktop, changed by the program's messages and by the user's keys and clicks.

use super::native::{Native, WM_COMMAND, near, with};
use super::native_common::{self as common, COMBO, Common, PROGRESS, STATUS};
use super::native_focus as focus;
use super::native_listview::{self as listview, LISTVIEW};
use super::native_scroll::{self as scroll, SCROLL};
use super::native_tabs::{self as tabs, STRIP, TAB};
use crate::text;
use alloc::string::String;
use alloc::vec::Vec;

pub const STATIC: u8 = 0;
pub const BUTTON: u8 = 1;
pub const EDIT: u8 = 2;
pub const CHECKBOX: u8 = 3;
pub const RADIO: u8 = 4;
pub const GROUP: u8 = 5;
pub const LISTBOX: u8 = 6;
/// Height of a row of a list box.
pub const LIST_ROW: i32 = 16;
/// What one list box may hold: the program decides how much it adds.
const LIST_ITEMS: usize = 256;

/// A control inside a window: the desktop draws it, a click on a button sends WM_COMMAND.
#[derive(Clone)]
pub struct Child {
    pub handle: u64,
    pub control: u64, // the id the program gave it (the menu argument of CreateWindowEx)
    pub kind: u8,
    pub checked: bool,
    pub rect: (i32, i32, i32, i32), // x, y, width, height
    pub text: String,
    pub auto: bool,  // a radio button that unchecks the others of its group by itself
    pub group: bool, // starts a new group (WS_GROUP)
    pub tabstop: bool,
    pub enabled: bool,
    pub default: bool, // the button Enter presses in a dialog (BS_DEFPUSHBUTTON)
    pub prefix: bool,  // `&` marks the mnemonic (not with SS_NOPREFIX)
    pub items: Vec<String>,
    pub selected: Option<usize>,
    pub top: usize, // the first row shown
    pub common: Common,
}

/// The kind of a control of the system's classes (in lower case) and whether it is an automatic radio button.
pub fn control_kind(class: &str, style: u64) -> Option<(u8, bool)> {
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
        "combobox" => (COMBO, false),
        "msctls_progress32" => (PROGRESS, false),
        "msctls_statusbar32" => (STATUS, false),
        "scrollbar" => (SCROLL, false),
        "systabcontrol32" => (TAB, false),
        "syslistview32" => (LISTVIEW, false),
        _ => return None,
    })
}

/// Handles of controls: this plus the window id times 256 plus the index.
pub const CHILD_BASE: u64 = 0x4000_0000;

pub(super) fn split(handle: u64) -> (u32, usize) {
    let at = handle.wrapping_sub(CHILD_BASE);
    ((at / 256) as u32, (at % 256) as usize)
}

pub fn add_child(id: u32, control: u64, kind: u8, rect: (i32, i32, i32, i32), text: String) -> u64 {
    with(id, |w| {
        if w.children.len() >= 255 {
            return 0;
        }
        let handle = CHILD_BASE + id as u64 * 256 + w.children.len() as u64;
        let rect = (near(rect.0), near(rect.1), near(rect.2), near(rect.3));
        // the title of a status bar is the text of its first part
        let items = if kind == STATUS { alloc::vec![text.clone()] } else { Vec::new() };
        w.children.push(Child {
            handle,
            control,
            kind,
            checked: false,
            rect,
            text,
            auto: false,
            group: false,
            tabstop: false,
            enabled: true,
            default: false,
            prefix: true,
            items,
            selected: None,
            top: 0,
            common: Common::new(),
        });
        handle
    })
    .unwrap_or(0)
}

fn with_child<R>(handle: u64, act: impl FnOnce(&mut Child) -> R) -> Option<R> {
    let (id, index) = split(handle);
    with(id, |w| w.children.get_mut(index).map(act)).flatten()
}

const WS_TABSTOP: u32 = 0x1_0000;
const WS_GROUP: u32 = 0x2_0000;
const WS_DISABLED: u32 = 0x0800_0000;
const SS_NOPREFIX: u32 = 0x80;

/// What the window style of `CreateWindowEx` says about a control.
pub fn set_child_style(handle: u64, auto: bool, style: u32) {
    with_child(handle, |c| {
        c.auto = auto;
        c.group = style & WS_GROUP != 0;
        c.tabstop = style & WS_TABSTOP != 0;
        c.enabled = style & WS_DISABLED == 0;
        c.default = c.kind == BUTTON && style & 0xF == 1;
        c.prefix = c.kind != STATIC || style & SS_NOPREFIX == 0;
        // BS_NOTIFY; CBS_DROPDOWNLIST is the only combo box without a field; SBS_VERT; LVS_NOCOLUMNHEADER
        c.common.notify = style & 0x4000 != 0;
        c.common.editable = c.kind == COMBO && style & 3 != 3;
        c.common.vertical = c.kind == SCROLL && style & 1 != 0;
        c.common.headerless = c.kind == LISTVIEW && (style & 0x4000 != 0 || style & 3 != 1);
    });
}

/// `EnableWindow` of a control: true if it was disabled before.
pub fn enable_child(handle: u64, enable: bool) -> Option<bool> {
    let (id, index) = split(handle);
    with(id, |w| {
        if !enable && index < w.children.len() {
            common::set_dropped(w, index, false);
        }
        w.children.get_mut(index).map(|c| !core::mem::replace(&mut c.enabled, enable))
    })
    .flatten()
}

pub fn child_kind(handle: u64) -> Option<u8> {
    let (id, index) = split(handle);
    super::native::peek(id, |w| w.children.get(index).map(|c| c.kind)).flatten()
}

pub fn child_enabled(handle: u64) -> Option<bool> {
    with_child(handle, |c| c.enabled)
}

/// `ShowWindow` of a control: true if it was shown before.
pub fn show_child(handle: u64, show: bool) -> bool {
    let (id, index) = split(handle);
    with(id, |w| {
        if !show && index < w.children.len() {
            common::set_dropped(w, index, false);
        }
        w.children.get_mut(index).map(|c| !core::mem::replace(&mut c.common.hidden, !show))
    })
    .flatten()
    .unwrap_or(false)
}

pub fn set_child_text(handle: u64, text: String) -> bool {
    with_child(handle, |c| match c.kind {
        STATUS => match c.items.first_mut() {
            Some(first) => *first = text,
            None => c.items.push(text),
        },
        COMBO => (c.text, c.selected) = (text, None),
        _ => c.text = text,
    })
    .is_some()
}

pub fn child_text(handle: u64) -> Option<String> {
    with_child(handle, |c| match c.kind {
        STATUS => c.items.first().cloned().unwrap_or_default(),
        COMBO if !c.common.editable => c.selected.and_then(|at| c.items.get(at)).cloned().unwrap_or_default(),
        _ => c.text.clone(),
    })
}

pub(super) fn note(w: &mut Native, code: u64, control: u64, handle: u64) {
    w.push(WM_COMMAND, code << 16 | control & 0xFFFF, handle);
}

/// Scrolls so that the selected row is shown.
fn show_selected(child: &mut Child) {
    let rows = ((child.rect.3 - 4) / LIST_ROW).max(1) as usize;
    if let Some(at) = child.selected {
        child.top = child.top.clamp(at.saturating_sub(rows - 1), at);
    }
}

/// The control under the pointer that takes clicks.
pub fn child_at(w: &Native, x: i32, y: i32) -> Option<usize> {
    w.children.iter().position(|c| {
        // the height of a combo box includes its list: closed, only the field is there
        // and only the strip of a tab control: the page below belongs to its siblings
        let height = match c.kind {
            COMBO => c.rect.3.min(common::FIELD),
            TAB => c.rect.3.min(STRIP),
            _ => c.rect.3,
        };
        let inside = x >= c.rect.0 && y >= c.rect.1 && x < c.rect.0 + c.rect.2 && y < c.rect.1 + height;
        !matches!(c.kind, STATIC | GROUP | PROGRESS | STATUS) && c.enabled && !c.common.hidden && inside
    })
}

/// The left button went down on control `index` at (x, y) of the window.
pub fn press_child(w: &mut Native, index: usize, x: i32, y: i32) {
    match w.children[index].kind {
        EDIT => focus::set(w, Some(index)),
        LISTBOX => {
            focus::set(w, Some(index));
            let child = &mut w.children[index];
            let row = child.top + ((y - child.rect.1 - 2) / LIST_ROW).max(0) as usize;
            if row < child.items.len() {
                child.selected = Some(row);
                let (control, handle) = (child.control, child.handle);
                note(w, 1, control, handle); // LBN_SELCHANGE
            }
        }
        COMBO => common::press(w, index, x),
        TAB => tabs::press(w, index, x),
        LISTVIEW => listview::press(w, index, x, y),
        _ => {
            focus::set(w, Some(index));
            w.pressed = Some(index);
        }
    }
}

/// The button came up: a click if it is still over the control that was pressed.
pub fn release_child(w: &mut Native, over: Option<usize>) {
    let Some(index) = w.pressed.take().filter(|&p| Some(p) == over) else { return };
    click(w, index);
}

/// A click on a button, check box or radio button, by the mouse or the keyboard.
pub(super) fn click(w: &mut Native, index: usize) {
    let kind = w.children[index].kind;
    if kind == CHECKBOX {
        w.children[index].checked = !w.children[index].checked;
    }
    if kind == RADIO && w.children[index].auto {
        check_radio(w, index);
    }
    let child = &w.children[index];
    let (control, handle) = (child.control, child.handle);
    note(w, 0, control, handle);
}

/// Checks a radio button and unchecks the others of its group: the radio buttons next to it, up to WS_GROUP.
fn check_radio(w: &mut Native, index: usize) {
    let mut first = index;
    while first > 0 && !w.children[first].group && w.children[first - 1].kind == RADIO {
        first -= 1;
    }
    let mut end = index + 1;
    while end < w.children.len() && w.children[end].kind == RADIO && !w.children[end].group {
        end += 1;
    }
    for (n, child) in w.children[first..end].iter_mut().enumerate() {
        child.checked = first + n == index;
    }
}

/// A key for the window: the control that has the focus takes it. An edit tells the parent with EN_CHANGE, a list box
/// with LBN_SELCHANGE.
pub fn key(id: u32, c: char) -> bool {
    with(id, |w| {
        let Some(index) = w.focus else { return false };
        let Some(child) = w.children.get_mut(index).filter(|c| c.enabled && !c.common.hidden) else { return false };
        if c == ' ' && matches!(child.kind, BUTTON | CHECKBOX | RADIO) {
            click(w, index);
            return true;
        }
        let (control, handle) = (child.control, child.handle);
        match child.kind {
            COMBO => return common::key(w, index, c),
            SCROLL => return scroll::key(w, index, c),
            TAB => return tabs::key(w, index, c),
            LISTVIEW => return listview::key(w, index, c),
            _ => {}
        }
        if child.kind == LISTBOX {
            let at = match (c, child.selected) {
                (text::UP, Some(at)) => at.saturating_sub(1),
                (text::DOWN, Some(at)) => at + 1,
                (text::UP | text::DOWN, None) => 0,
                _ => return false,
            };
            if at < child.items.len() && child.selected != Some(at) {
                child.selected = Some(at);
                show_selected(child);
                note(w, 1, control, handle);
            }
            return true;
        }
        if child.kind != EDIT {
            return false;
        }
        match c {
            '\x08' => {
                child.text.pop();
            }
            // Ctrl+C, X and V: a field has no selection, so the first two take all of it
            '\x03' => {
                crate::clipboard::set(child.text.clone());
                return true;
            }
            '\x18' => {
                crate::clipboard::set(core::mem::take(&mut child.text));
            }
            '\x16' => paste(child),
            // the codes of cursor and function keys are private use characters, not text
            c if !c.is_control() && !('\u{E000}'..='\u{F8FF}').contains(&c) && child.text.len() < 1024 => {
                child.text.push(c)
            }
            // Enter, Tab and the arrows go on to the window: a dialog presses its default button or moves the focus
            _ => return false,
        }
        note(w, 0x300, control, handle);
        true
    })
    .unwrap_or(false)
}

/// The clipboard's first line at the end of a text field.
fn paste(child: &mut Child) {
    let Some(text) = crate::clipboard::get() else { return };
    for c in text.lines().next().unwrap_or_default().chars().filter(|c| !c.is_control()) {
        if child.text.len() >= 1024 {
            break;
        }
        child.text.push(c);
    }
}

/// The wheel over a list box scrolls it; false if there is none under the pointer.
pub fn wheel(id: u32, x: i32, y: i32, down: i32) -> bool {
    with(id, |w| {
        if common::wheel(w, x, y, down) {
            return true;
        }
        let Some(child) = child_at(w, x, y).map(|i| &mut w.children[i]) else { return false };
        if child.kind == LISTVIEW {
            listview::wheel(child, down);
            return true;
        }
        if child.kind != LISTBOX {
            return false;
        }
        let rows = ((child.rect.3 - 4) / LIST_ROW).max(1) as usize;
        let last = child.items.len().saturating_sub(rows);
        child.top = (child.top as i64 + i64::from(down.clamp(-64, 64))).clamp(0, last as i64) as usize;
        true
    })
    .unwrap_or(false)
}

/// A program moves or resizes one of its controls.
pub fn set_child_rect(handle: u64, position: Option<(i32, i32)>, size: Option<(i32, i32)>) {
    with_child(handle, |child| {
        if let Some((x, y)) = position {
            (child.rect.0, child.rect.1) = (near(x), near(y));
        }
        if let Some((width, height)) = size {
            (child.rect.2, child.rect.3) = (near(width).max(1), near(height).max(1));
        }
    });
}

/// The `DLGC_` bits of a control (`WM_GETDLGCODE`).
pub fn dialog_code(handle: u64) -> u64 {
    with_child(handle, |child| match child.kind {
        EDIT => 0x0001 | 0x0008 | 0x0080,  // arrows, selecting text, characters
        LISTBOX => 0x0001 | 0x0080,        // arrows, characters
        RADIO => 0x2000 | 0x0040,          // a button that is a radio button
        COMBO => 0x0001 | 0x0080,          // arrows, characters
        SCROLL | TAB | LISTVIEW => 0x0001, // arrows
        BUTTON => 0x2000 | if child.default { 0x10 } else { 0x20 },
        CHECKBOX => 0x2000,
        _ => 0x0100, // static
    })
    .unwrap_or(0)
}

/// The messages to a control that carry no text: BM_GETCHECK, BM_SETCHECK and the LB_ ones; others are not understood.
pub fn child_message(handle: u64, message: u32, wparam: u64) -> u64 {
    // BM_CLICK: as a click of the mouse, unless the control is disabled
    if message == 0xF5 {
        let (id, index) = split(handle);
        with(id, |w| {
            if w.children.get(index).is_some_and(|c| c.enabled && matches!(c.kind, BUTTON | CHECKBOX | RADIO)) {
                click(w, index);
            }
        });
        return 0;
    }
    // WM_CUT, WM_COPY, WM_PASTE
    if matches!(message, 0x300..=0x302) {
        let changed = with_child(handle, |child| {
            if child.kind != EDIT {
                return None;
            }
            match message {
                0x300 => drop(crate::clipboard::set(core::mem::take(&mut child.text))),
                0x301 => drop(crate::clipboard::set(child.text.clone())),
                _ => paste(child),
            }
            (message != 0x301).then_some(child.control)
        });
        if let Some(control) = changed.flatten() {
            let (id, _) = split(handle);
            with(id, |w| note(w, 0x300, control, handle));
        }
        return 0;
    }
    const LB_ERR: u64 = u64::MAX;
    with_child(handle, |child| match message {
        0x184 | 0x186 | 0x188 | 0x18B if child.kind != LISTBOX => LB_ERR,
        0xF0 => child.checked as u64,
        0xF1 => {
            child.checked = wparam != 0;
            0
        }
        0x184 => {
            (child.items, child.selected, child.top) = (Vec::new(), None, 0);
            0
        }
        0x186 => {
            child.selected = Some(wparam as u32 as usize).filter(|&at| at < child.items.len());
            show_selected(child);
            child.selected.map_or(LB_ERR, |at| at as u64)
        }
        0x188 => child.selected.map_or(LB_ERR, |at| at as u64),
        0x18B => child.items.len() as u64,
        _ => 0,
    })
    .unwrap_or(0)
}

/// LB_INSERTSTRING and, at the end, LB_ADDSTRING; answers the index, or LB_ERRSPACE.
pub fn list_insert(handle: u64, at: usize, text: String) -> u64 {
    with_child(handle, |child| {
        if child.kind != LISTBOX || child.items.len() >= LIST_ITEMS {
            return u64::MAX - 1;
        }
        let at = at.min(child.items.len());
        child.items.insert(at, text);
        at as u64
    })
    .unwrap_or(u64::MAX)
}

pub fn list_text(handle: u64, at: usize) -> Option<String> {
    with_child(handle, |child| child.items.get(at).cloned()).flatten()
}

pub fn child_by_control(id: u32, control: u64) -> u64 {
    with(id, |w| w.children.iter().find(|c| c.control == control).map_or(0, |c| c.handle)).unwrap_or(0)
}

/// Controls to draw, with whether each is pressed and whether it has the focus.
pub fn children(id: u32) -> Vec<(Child, bool, bool)> {
    super::native::peek(id, |w| {
        w.children.iter().enumerate().map(|(i, c)| (c.clone(), w.pressed == Some(i), w.focus == Some(i))).collect()
    })
    .unwrap_or_default()
}
