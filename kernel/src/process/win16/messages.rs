//! The message loop of a 16 bit program: the events of its windows as 16 bit messages.

use super::api::{Call, Enter, Far, Function, function};
use super::{controls, dialog, user};
use crate::gui::native::{self, WM_CLOSE, WM_COMMAND, WM_PAINT, WM_QUIT, WM_TIMER};
use crate::process::{cpu, task};

pub(super) const API: &[Function] = &[
    function("USER", 6, "POSTQUITMESSAGE", 2, post_quit),
    function("USER", 108, "GETMESSAGE", 10, get_message),
    function("USER", 109, "PEEKMESSAGE", 12, peek_message),
    function("USER", 110, "POSTMESSAGE", 10, post_message),
    function("USER", 111, "SENDMESSAGE", 10, send_message),
    function("USER", 114, "DISPATCHMESSAGE", 4, dispatch_message),
];

pub(super) struct Message {
    pub hwnd: u16,
    pub message: u16,
    pub wparam: u16,
    pub lparam: u32,
    /// The modifier keys held when it happened (`input::Mods`).
    pub mods: u8,
}

fn post_quit(call: &mut Call) -> Option<u32> {
    let code = call.word(0)?;
    call.process.win16.as_mut()?.windows.quit = Some(code);
    Some(0)
}

/// An event of the window `id` as the program sees it: the notification of a control packs its handle and code.
fn translate(call: &Call, id: u32, event: native::Event) -> Option<Message> {
    let windows = &call.process.win16.as_ref()?.windows;
    let (message, mut wparam, mut lparam) = (event.message as u16, event.wparam as u16, event.lparam as u32);
    if event.message == WM_COMMAND && event.lparam != 0 {
        let control = controls::handle_of(windows, event.lparam);
        if control != 0 {
            wparam = event.wparam as u16;
            lparam = ((event.wparam >> 16) as u32) << 16 | control as u32;
        }
    }
    Some(Message { hwnd: windows.handle_of(id), message, wparam, lparam, mods: event.mods })
}

/// The next message; with `wait` it sleeps until there is one.
pub(super) fn next(call: &mut Call, only: u16, wait: bool) -> Option<Option<Message>> {
    fetch(call, only, wait, native::next_message)
}

type Source = fn(u32, Option<u32>, u64) -> Option<(u32, native::Event)>;

fn fetch(call: &mut Call, only: u16, wait: bool, source: Source) -> Option<Option<Message>> {
    let owner = call.process.id;
    let filter = call.process.win16.as_ref()?.windows.window(only).map(|w| w.0);
    let quit = |code| Message { hwnd: 0, message: WM_QUIT as u16, wparam: code, lparam: 0, mods: 0 };
    loop {
        if let Some((id, event)) = source(owner, filter, cpu::ticks()) {
            return Some(Some(translate(call, id, event)?));
        }
        if let Some(code) = call.process.win16.as_ref()?.windows.quit {
            return Some(Some(quit(code)));
        }
        if !wait {
            return Some(None);
        }
        // Ctrl+C: the program is ended when the call returns
        if call.process.interrupted() {
            return Some(Some(quit(0)));
        }
        call.process.own.unlock();
        task::wait(task::message_key(owner), 1);
        call.process.own.lock();
    }
}

/// MSG: window, message, wparam (words), lparam, time, pointer (two words each).
fn put_message(call: &mut Call, at: Far, m: &Message) -> Option<()> {
    let mut data = [0u8; 18];
    for (n, value) in [(0, m.hwnd), (2, m.message), (4, m.wparam)] {
        data[n..n + 2].copy_from_slice(&value.to_le_bytes());
    }
    data[6..10].copy_from_slice(&m.lparam.to_le_bytes());
    data[10..14].copy_from_slice(&user::tick_count(call)?.to_le_bytes());
    // what `TranslateAccelerator` and `GetKeyState` answer about: the message the program has now
    call.process.win16.as_mut()?.windows.mods = m.mods;
    call.write(at, &data)
}

fn get_message(call: &mut Call) -> Option<u32> {
    let (only, at) = (call.word(4)?, call.far(6)?);
    let message = next(call, only, true)??;
    put_message(call, at, &message)?;
    Some((message.message as u32 != WM_QUIT) as u32)
}

/// PeekMessage(message, window, first, last, flags): without PM_REMOVE the message stays in the queue.
fn peek_message(call: &mut Call) -> Option<u32> {
    let (flags, only, at) = (call.word(0)?, call.word(6)?, call.far(8)?);
    let source: Source = if flags & 1 != 0 { native::next_message } else { native::first_message };
    let Some(message) = fetch(call, only, false, source)? else { return Some(0) };
    put_message(call, at, &message)?;
    Some(1)
}

fn dispatch_message(call: &mut Call) -> Option<u32> {
    if dialog::returned(call)? {
        return Some(0);
    }
    let at = call.far(0)?;
    let data: [u8; 10] = call.read(at)?;
    let word = |n: usize| u16::from_le_bytes([data[n], data[n + 1]]);
    let (handle, message, wparam) = (word(0), word(2), word(4));
    let mut lparam = u32::from_le_bytes([data[6], data[7], data[8], data[9]]);
    let windows = &call.process.win16.as_ref()?.windows;
    let Some((id, mut procedure)) = windows.window(handle) else { return Some(0) };
    // a timer with a function calls that one
    if message as u32 == WM_TIMER && lparam != 0 {
        procedure = Far::from(lparam);
        lparam = 0;
    }
    // the dialog's own window is painted by the system
    if message as u32 == WM_PAINT && windows.is_dialog(handle) {
        native::with(id, user::paint);
    }
    // a modeless dialog that does not handle WM_CLOSE is cancelled: the call is made again to see
    if message as u32 == WM_CLOSE && windows.is_modeless(handle) {
        dialog::watch(call, id);
        call.enter(Enter::again(procedure, (handle, message, wparam, lparam)));
    } else {
        call.enter(Enter::new(procedure, (handle, message, wparam, lparam), None));
    }
    Some(0)
}

fn send_message(call: &mut Call) -> Option<u32> {
    if dialog::returned(call)? {
        return Some(call.registers.bx as u32);
    }
    let (lparam, wparam, message, handle) = (call.long(0)?, call.word(4)?, call.word(6)?, call.word(8)?);
    if controls::native_of(call, handle).is_some() {
        return controls::message(call, handle, message, wparam, lparam);
    }
    let windows = &call.process.win16.as_ref()?.windows;
    let Some((id, procedure)) = windows.window(handle) else { return Some(0) };
    // as with DispatchMessage: a modeless dialog that leaves WM_CLOSE alone is cancelled
    if message as u32 == WM_CLOSE && windows.is_modeless(handle) {
        dialog::watch(call, id);
        call.enter(Enter::again(procedure, (handle, message, wparam, lparam)));
    } else {
        call.enter(Enter::new(procedure, (handle, message, wparam, lparam), None));
    }
    Some(0)
}

fn post_message(call: &mut Call) -> Option<u32> {
    let (lparam, wparam, message, handle) = (call.long(0)?, call.word(4)?, call.word(6)?, call.word(8)?);
    let Some((id, _)) = call.process.win16.as_ref()?.windows.window(handle) else { return Some(0) };
    native::post(id, message as u32, wparam as u64, lparam as u64);
    Some(1)
}
