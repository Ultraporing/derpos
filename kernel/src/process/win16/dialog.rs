//! Modal dialogs of 16 bit programs: `DialogBox` makes a window from a dialog template and serves it until
//! `EndDialog`. The kernel does not call the procedure: its thunk hands one message to it at a time and then calls the
//! function again (`api::Enter::again`), which finds its dialog by the stack pointer. A dialog unit is 2 by 2 pixels.
//! `CreateDialog` makes the window only: the program's own loop serves it, with `IsDialogMessage`.

use super::api::{Call, Enter, Far, Function, function};
use super::messages::{self, Message};
use super::resources::{self, Name};
use super::user;
use super::{controls, gdi, menus};
use crate::gui::native::{self, WM_CLOSE, WM_COMMAND, WM_KEYDOWN, WM_PAINT, WM_QUIT, WM_SYSCHAR, WM_TIMER};
use crate::gui::{native_dialog, native_place};
use crate::input::Mods;
use alloc::string::String;
use alloc::vec::Vec;

pub(super) const API: &[Function] = &[
    function("USER", 87, "DIALOGBOX", 12, dialog_box),
    function("USER", 88, "ENDDIALOG", 4, end_dialog),
    function("USER", 89, "CREATEDIALOG", 12, create_dialog),
    function("USER", 90, "ISDIALOGMESSAGE", 6, is_dialog_message),
    function("USER", 239, "DIALOGBOXPARAM", 16, dialog_box_param),
    function("USER", 241, "CREATEDIALOGPARAM", 16, create_dialog_param),
];

/// The functions that are called again after their procedure has run.
pub(super) fn loops(ordinal: u16) -> bool {
    matches!(ordinal, 53 | 87 | 90 | 107 | 111 | 114 | 239)
}

/// Dialogs one program may have open at once, one inside the other.
const DEPTH: usize = 8;
/// Modeless dialogs one program may have open, and calls of `IsDialogMessage` and `DispatchMessage` waiting for one.
const MODELESS: usize = 16;
/// Controls of one template, and what is kept of a caption or a control's text.
const ITEMS: usize = 64;
const TEXT: usize = 1024;
const WM_INITDIALOG: u16 = 0x0110;
const IDCANCEL: u64 = 2;
const DS_SETFONT: u32 = 0x40;
const WS_CHILD: u32 = 0x4000_0000;
const WS_VISIBLE: u32 = 0x1000_0000;
/// What `DialogBox` answers if there is no dialog.
const FAILED: u32 = 0xFFFF;

/// A dialog that is being served, by the call that does it.
pub(super) struct Modal {
    /// SS:SP of the `DialogBox` call.
    stack: (u16, u32),
    handle: u16,
    window: u32,
    /// The window disabled for it, 0 for none.
    owner: u32,
    ended: Option<u16>,
    /// What the procedure was given last, and the window of the dialog it was for.
    last: u32,
    target: u32,
}

impl Modal {
    pub fn handle(&self) -> u16 {
        self.handle
    }
}

struct Item {
    style: u32,
    id: u16,
    rect: (i32, i32, i32, i32),
    class: &'static str,
    text: String,
}

struct Template {
    style: u32,
    size: (i32, i32),
    title: String,
    items: Vec<Item>,
}

/// Reads a dialog template; every read is bounded by the resource's data.
struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, length: usize) -> Option<&'a [u8]> {
        let bytes = self.data.get(self.at..self.at.checked_add(length)?)?;
        self.at += length;
        Some(bytes)
    }

    fn byte(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }

    fn word(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes(self.take(2)?.try_into().ok()?))
    }

    fn long(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }

    /// A string, or a number after a byte FFh (then the empty string).
    fn name(&mut self) -> Option<String> {
        if self.data.get(self.at) == Some(&0xFF) {
            self.take(3)?;
            return Some(String::new());
        }
        let length = self.data.get(self.at..)?.iter().position(|&b| b == 0)?;
        let text = self.take(length + 1)?;
        Some(text[..length].iter().take(TEXT).map(|&b| b as char).collect())
    }
}

/// The 16 bit `DLGTEMPLATE`: style, number of items, position, size, menu, class, caption, font; then the items.
fn parse(data: &[u8]) -> Option<Template> {
    let mut r = Reader { data, at: 0 };
    let style = r.long()?;
    let count = r.byte()? as usize;
    if count > ITEMS {
        return None;
    }
    let (_x, _y, width, height) = (r.word()?, r.word()?, r.word()?, r.word()?);
    let (_menu, _class, title) = (r.name()?, r.name()?, r.name()?);
    if style & DS_SETFONT != 0 {
        r.word()?;
        r.name()?;
    }
    let size = ((width as i16).max(0) as i32 * 2, (height as i16).max(0) as i32 * 2);
    let mut items = Vec::with_capacity(count);
    for _ in 0..count {
        let [x, y, w, h] = [r.word()?, r.word()?, r.word()?, r.word()?].map(|v| v as i16 as i32 * 2);
        let (id, item_style) = (r.word()?, r.long()?);
        let class = match r.data.get(r.at)? {
            0x80..=0xFE => match r.byte()? {
                0x80 => "button",
                0x81 => "edit",
                0x82 => "static",
                0x83 => "listbox",
                _ => "",
            },
            _ => match r.name()?.to_ascii_lowercase().as_str() {
                "button" => "button",
                "edit" => "edit",
                "static" => "static",
                "listbox" => "listbox",
                _ => "",
            },
        };
        let text = r.name()?;
        let extra = r.byte()? as usize;
        r.take(extra)?;
        let rect = (x, y, w.max(1), h.max(1));
        items.push(Item { style: item_style | WS_CHILD | WS_VISIBLE, id, rect, class, text });
    }
    Some(Template { style, size, title, items })
}

/// Makes the window and the controls of the dialog; its handle, its window and the first control.
fn open(call: &mut Call, template: Template, procedure: Far) -> Option<(u16, u32, u16)> {
    let style = native_place::effective(template.style & !(WS_CHILD | WS_VISIBLE));
    let owner = call.process.id;
    let background = gdi::background(&call.process.win16.as_ref()?.windows, 16);
    let id = native::create(owner, template.title, template.size.0, template.size.1, 0, background);
    if id == 0 {
        return None;
    }
    native::with(id, |w| w.place.style = style);
    let Some(handle) = call.process.win16.as_mut()?.windows.add(id, procedure) else {
        native::close(id);
        return None;
    };
    let mut first = 0;
    for item in template.items {
        let made = controls::create(call, id, item.class, item.style, item.id, item.rect, item.text);
        if first == 0 {
            first = made;
        }
    }
    Some((handle, id, first))
}

/// The first call: the dialog is made and its owner disabled; the procedure gets `WM_INITDIALOG`.
fn start(call: &mut Call, name: Far, parent: u16, procedure: Far, param: u32) -> Option<u32> {
    let name: Name = resources::name_at(call, name)?;
    let template = resources::find(call, resources::DIALOG, &name).and_then(|data| parse(&data));
    let windows = &call.process.win16.as_ref()?.windows;
    if windows.modals.len() >= DEPTH || !crate::gui::active() {
        return Some(FAILED);
    }
    let parent = windows.window(parent).map_or(0, |w| w.0);
    let Some((handle, window, first)) = template.and_then(|t| open(call, t, procedure)) else { return Some(FAILED) };
    // an owner that is disabled already stays so afterwards
    let was_enabled = parent != 0 && native::with(parent, |w| !core::mem::replace(&mut w.disabled, true)) == Some(true);
    native::with(window, |w| w.owner_window = parent);
    let stack = (call.ss, call.sp);
    let owner = if was_enabled { parent } else { 0 };
    let (last, target) = (WM_INITDIALOG as u32, window);
    let modal = Modal { stack, handle, window, owner, ended: None, last, target };
    call.process.win16.as_mut()?.windows.modals.push(modal);
    call.enter(Enter::again(procedure, (handle, WM_INITDIALOG, first, param)));
    Some(0)
}

/// Takes the dialog down and answers what `DialogBox` returns.
fn close(call: &mut Call, at: usize, result: u16) -> Option<u32> {
    let windows = &mut call.process.win16.as_mut()?.windows;
    let modal = windows.modals.remove(at);
    if modal.owner != 0 {
        native::with(modal.owner, |w| w.disabled = false);
    }
    windows.remove(modal.handle);
    menus::destroy_of(call, modal.window);
    native::close(modal.window);
    Some(result as u32)
}

/// What Windows does with a message the procedure did not handle, as far as a dialog needs it.
fn after(call: &mut Call, at: usize) -> Option<()> {
    let modal = &call.process.win16.as_ref()?.windows.modals[at];
    let (window, last, target, handled) = (modal.window, modal.last, modal.target, call.registers.bx != 0);
    match last {
        m if m == WM_INITDIALOG as u32 && handled => {
            native::with(window, |w| {
                w.focus = native_dialog::next_tab(&w.children, None, false);
                w.cues = true;
            });
        }
        WM_CLOSE if !handled => native::post(target, WM_COMMAND, IDCANCEL, 0),
        _ => {}
    }
    Some(())
}

/// A later call: the dialog's messages (and those of the program's other windows) go on until it is ended.
fn step(call: &mut Call, at: usize) -> Option<u32> {
    after(call, at)?;
    loop {
        let modal = &call.process.win16.as_ref()?.windows.modals[at];
        let (window, ended) = (modal.window, modal.ended);
        if ended.is_some() || native::peek(window, |_| ()).is_none() {
            return close(call, at, ended.unwrap_or(FAILED as u16));
        }
        let Message { hwnd, message, wparam, mut lparam, mods } = messages::next(call, 0, true)??;
        let shift = mods & Mods::SHIFT != 0;
        call.process.win16.as_mut()?.windows.mods = mods;
        // PostQuitMessage or Ctrl+C: the loop of the program hears of it after the dialog
        if message as u32 == WM_QUIT {
            return close(call, at, 0);
        }
        let windows = &call.process.win16.as_ref()?.windows;
        let Some((id, mut procedure)) = windows.window(hwnd) else { continue };
        let message_number = message as u32;
        if id == window
            && matches!(message_number, WM_KEYDOWN | WM_SYSCHAR)
            && native_dialog::window_key(id, message_number, wparam as u64, shift)
        {
            continue;
        }
        // every dialog is painted by the system, also one below the dialog served here: else its paint stays due
        if message_number == WM_PAINT && windows.is_dialog(hwnd) {
            native::with(id, user::paint);
        }
        if message_number == WM_TIMER && lparam != 0 {
            procedure = Far::from(lparam);
            lparam = 0;
        }
        // only the dialog's own messages count for what happens after its procedure, and the close box of a modeless
        // one, which works while this one is open
        let cancel = message_number == WM_CLOSE && windows.is_modeless(hwnd);
        let modal = &mut call.process.win16.as_mut()?.windows.modals[at];
        modal.last = if hwnd == modal.handle || cancel { message_number } else { 0 };
        modal.target = id;
        call.enter(Enter::again(procedure, (hwnd, message, wparam, lparam)));
        return Some(0);
    }
}

fn serve(call: &mut Call, name: Far, parent: u16, procedure: Far, param: u32) -> Option<u32> {
    let stack = (call.ss, call.sp);
    let found = call.process.win16.as_ref()?.windows.modals.iter().position(|m| m.stack == stack);
    match found {
        Some(at) => {
            // dialogs opened above this one whose calls never came back are gone with them
            while call.process.win16.as_ref()?.windows.modals.len() > at + 1 {
                close(call, at + 1, 0)?;
            }
            step(call, at)
        }
        None => start(call, name, parent, procedure, param),
    }
}

/// Makes a modeless dialog; its window handle, 0 if it cannot be made.
fn create(call: &mut Call, name: Far, parent: u16, procedure: Far, param: u32) -> Option<u32> {
    let name: Name = resources::name_at(call, name)?;
    let template = resources::find(call, resources::DIALOG, &name).and_then(|data| parse(&data));
    let windows = &mut call.process.win16.as_mut()?.windows;
    // the handles of dialogs that have been destroyed are free again
    let gone: Vec<u16> = windows
        .modeless
        .iter()
        .copied()
        .filter(|&h| windows.window(h).is_none_or(|(id, _)| native::peek(id, |_| ()).is_none()))
        .collect();
    for handle in gone {
        windows.remove(handle);
        windows.modeless.retain(|&h| h != handle);
    }
    if windows.modeless.len() >= MODELESS || !crate::gui::active() {
        return Some(0);
    }
    let parent = windows.window(parent).map_or(0, |w| w.0);
    let Some((handle, window, first)) = template.and_then(|t| open(call, t, procedure)) else { return Some(0) };
    native::with(window, |w| {
        w.owner_window = parent;
        w.focus = native_dialog::next_tab(&w.children, None, false);
        w.cues = true;
    });
    call.process.win16.as_mut()?.windows.modeless.push(handle);
    call.enter(Enter::new(procedure, (handle, WM_INITDIALOG, first, param), Some(handle)));
    Some(handle as u32)
}

/// CreateDialog(instance, template, parent, procedure)
fn create_dialog(call: &mut Call) -> Option<u32> {
    let (procedure, parent, name) = (call.far(0)?, call.word(4)?, call.far(6)?);
    create(call, name, parent, procedure, 0)
}

/// CreateDialogParam(instance, template, parent, procedure, parameter)
fn create_dialog_param(call: &mut Call) -> Option<u32> {
    let (param, procedure, parent, name) = (call.long(0)?, call.far(4)?, call.word(8)?, call.far(10)?);
    create(call, name, parent, procedure, param)
}

/// The next return of this call's procedure is looked at (`returned`); `cancel` is the window to send `IDCANCEL` to if
/// the procedure does not handle the message, 0 for none.
pub(super) fn watch(call: &mut Call, cancel: u32) {
    let stack = (call.ss, call.sp);
    if let Some(win16) = call.process.win16.as_mut() {
        let waiting = &mut win16.windows.waiting;
        // procedures that never came back do not pile up
        if waiting.len() >= MODELESS {
            waiting.remove(0);
        }
        waiting.push((stack, cancel));
    }
}

/// Is this the call made again after its procedure? Then its message is finished.
pub(super) fn returned(call: &mut Call) -> Option<bool> {
    let (stack, handled) = ((call.ss, call.sp), call.registers.bx != 0);
    let waiting = &mut call.process.win16.as_mut()?.windows.waiting;
    let Some(at) = waiting.iter().rposition(|w| w.0 == stack) else { return Some(false) };
    let (_, cancel) = waiting.remove(at);
    if cancel != 0 && !handled {
        native::post(cancel, WM_COMMAND, IDCANCEL, 0);
    }
    Some(true)
}

/// IsDialogMessage(dialog, message): the keys move among the controls; other messages of the dialog go to its
/// procedure. True if the message was the dialog's.
fn is_dialog_message(call: &mut Call) -> Option<u32> {
    if returned(call)? {
        return Some(1);
    }
    let (at, handle) = (call.far(0)?, call.word(4)?);
    let data: [u8; 10] = call.read(at)?;
    let word = |n: usize| u16::from_le_bytes([data[n], data[n + 1]]);
    let (hwnd, message, wparam) = (word(0), word(2), word(4));
    let mut lparam = u32::from_le_bytes([data[6], data[7], data[8], data[9]]);
    let windows = &call.process.win16.as_ref()?.windows;
    let Some((id, mut procedure)) = windows.window(handle).filter(|_| hwnd == handle) else { return Some(0) };
    let (number, shift) = (message as u32, windows.mods & Mods::SHIFT != 0);
    if matches!(number, WM_KEYDOWN | WM_SYSCHAR) && native_dialog::window_key(id, number, wparam as u64, shift) {
        return Some(1);
    }
    if number == WM_PAINT && windows.is_dialog(handle) {
        native::with(id, user::paint);
    }
    if number == WM_TIMER && lparam != 0 {
        procedure = Far::from(lparam);
        lparam = 0;
    }
    let cancel = if number == WM_CLOSE && windows.is_modeless(handle) { id } else { 0 };
    watch(call, cancel);
    call.enter(Enter::again(procedure, (hwnd, message, wparam, lparam)));
    Some(1)
}

/// DialogBox(instance, template, parent, procedure)
fn dialog_box(call: &mut Call) -> Option<u32> {
    let (procedure, parent, name) = (call.far(0)?, call.word(4)?, call.far(6)?);
    serve(call, name, parent, procedure, 0)
}

/// DialogBoxParam(instance, template, parent, procedure, parameter)
fn dialog_box_param(call: &mut Call) -> Option<u32> {
    let (param, procedure, parent, name) = (call.long(0)?, call.far(4)?, call.word(8)?, call.far(10)?);
    serve(call, name, parent, procedure, param)
}

fn end_dialog(call: &mut Call) -> Option<u32> {
    let (result, handle) = (call.word(0)?, call.word(2)?);
    if let Some(modal) = call.process.win16.as_mut()?.windows.modals.iter_mut().find(|m| m.handle == handle) {
        modal.ended = Some(result);
    }
    Some(1)
}
