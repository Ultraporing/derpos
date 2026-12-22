//! USER: window classes, windows on the desktop (those of the Windows layer, `gui/native.rs`), the message loop,
//! painting, timers and message boxes. Handles are small numbers of the kernel's own tables.

use super::api::{Call, Far, Function, function};
use super::*;
use crate::gui::native::{self, WM_CLOSE, WM_CREATE, WM_DESTROY, WM_PAINT, WM_QUIT, WM_TIMER};

pub(super) const API: &[Function] = &[
    function("USER", 1, "MESSAGEBOX", 12, message_box),
    function("USER", 5, "INITAPP", 2, one),
    function("USER", 6, "POSTQUITMESSAGE", 2, post_quit),
    function("USER", 10, "SETTIMER", 10, set_timer),
    function("USER", 12, "KILLTIMER", 4, kill_timer),
    function("USER", 13, "GETTICKCOUNT", 0, tick_count),
    function("USER", 22, "SETFOCUS", 2, zero),
    function("USER", 33, "GETCLIENTRECT", 6, client_rect),
    function("USER", 37, "SETWINDOWTEXT", 6, set_window_text),
    function("USER", 39, "BEGINPAINT", 6, begin_paint),
    function("USER", 40, "ENDPAINT", 6, one),
    function("USER", 41, "CREATEWINDOW", 30, create_window),
    function("USER", 42, "SHOWWINDOW", 4, zero),
    function("USER", 53, "DESTROYWINDOW", 2, destroy_window),
    function("USER", 57, "REGISTERCLASS", 4, register_class),
    function("USER", 66, "GETDC", 2, get_dc),
    function("USER", 68, "RELEASEDC", 4, one),
    function("USER", 104, "MESSAGEBEEP", 2, zero),
    function("USER", 107, "DEFWINDOWPROC", 10, default_procedure),
    function("USER", 108, "GETMESSAGE", 10, get_message),
    function("USER", 109, "PEEKMESSAGE", 12, peek_message),
    function("USER", 110, "POSTMESSAGE", 10, post_message),
    function("USER", 111, "SENDMESSAGE", 10, send_message),
    function("USER", 113, "TRANSLATEMESSAGE", 4, zero),
    function("USER", 114, "DISPATCHMESSAGE", 4, dispatch_message),
    function("USER", 124, "UPDATEWINDOW", 2, update_window),
    function("USER", 125, "INVALIDATERECT", 8, invalidate),
    function("USER", 173, "LOADCURSOR", 6, one),
    function("USER", 174, "LOADICON", 6, one),
];

const HWND: u16 = 0x0100;
pub(super) const HDC: u16 = 0x0200;
/// Window classes and windows one program may have; a window's slot is not used again.
const CLASSES: usize = 64;
const SLOTS: usize = 64;
/// `CW_USEDEFAULT` of 16 bit Windows.
const DEFAULT: i16 = i16::MIN;

pub(super) struct Class {
    name: Vec<u8>,
    procedure: Far,
    background: Option<u32>,
}

/// What USER and GDI keep for a program.
#[derive(Default)]
pub(super) struct Windows {
    classes: Vec<Class>,
    /// By handle: the desktop's window and its procedure.
    slots: Vec<(u32, Far)>,
    pub brushes: Vec<u32>,
    quit: Option<u16>,
}

impl Windows {
    /// The desktop's window of a window handle.
    pub fn window(&self, handle: u16) -> Option<(u32, Far)> {
        self.slots.get(handle.checked_sub(HWND)? as usize).copied()
    }

    /// The desktop's window of a device context.
    pub fn context(&self, handle: u16) -> Option<u32> {
        Some(self.slots.get(handle.checked_sub(HDC)? as usize)?.0)
    }

    fn handle_of(&self, id: u32) -> u16 {
        self.slots.iter().position(|s| s.0 == id).map_or(0, |n| HWND + n as u16)
    }
}

fn zero(_: &mut Call) -> Option<u32> {
    Some(0)
}

fn one(_: &mut Call) -> Option<u32> {
    Some(1)
}

/// The window of the handle in the argument `at`.
fn window(call: &mut Call, at: u32) -> Option<Option<(u32, Far)>> {
    let handle = call.word(at)?;
    Some(call.process.win16.as_ref()?.windows.window(handle))
}

fn tick_count(_: &mut Call) -> Option<u32> {
    Some((cpu::ticks() * 1000 / cpu::TIMER_HZ) as u32)
}

fn message_box(call: &mut Call) -> Option<u32> {
    let flags = call.word(0)? as u32;
    let (caption, text) = (call.far(2)?, call.far(6)?);
    let (caption, text) = (call.text(caption)?, call.text(text)?);
    Some(call.process.ask_box(&caption, &text, flags) as u32)
}

fn register_class(call: &mut Call) -> Option<u32> {
    let at = call.far(0)?;
    let class: [u8; 26] = call.read(at)?;
    let word = |n: usize| u16::from_le_bytes([class[n], class[n + 1]]);
    let far = |n: usize| Far { offset: word(n), segment: word(n + 2) };
    let name = call.string(far(22))?.to_ascii_lowercase();
    let windows = &mut call.process.win16.as_mut()?.windows;
    if windows.classes.len() >= CLASSES {
        return Some(0);
    }
    let background = gdi::background(windows, word(16));
    windows.classes.push(Class { name, procedure: far(2), background });
    Some(0xC000 + windows.classes.len() as u32 - 1)
}

/// CreateWindow(class, title, style, x, y, width, height, parent, menu, instance, parameter): top level windows only.
/// The procedure gets WM_CREATE before the call returns.
fn create_window(call: &mut Call) -> Option<u32> {
    let parameter = call.long(0)?;
    let (parent, height, width) = (call.word(8)?, call.word(10)? as i16, call.word(12)? as i16);
    let (y, x, style) = (call.word(14)? as i16, call.word(16)? as i16, call.long(18)?);
    let (title_at, class_at) = (call.far(22)?, call.far(26)?);
    let title = call.text(title_at)?;
    // a class by its atom has no segment
    let name = match class_at.segment {
        0 => None,
        _ => Some(call.string(class_at)?.to_ascii_lowercase()),
    };
    if !crate::gui::active() {
        call.print(b"\nthis Windows program needs the desktop: start it after 'gui'\n");
        return Some(0);
    }
    let owner = call.process.id;
    let windows = &call.process.win16.as_ref()?.windows;
    let class = match &name {
        Some(name) => windows.classes.iter().find(|c| c.name == *name),
        None => windows.classes.get(class_at.offset.wrapping_sub(0xC000) as usize),
    };
    let Some((procedure, background)) = class.map(|c| (c.procedure, c.background)) else { return Some(0) };
    // children and controls are not there yet
    if parent != 0 || windows.slots.len() >= SLOTS {
        return Some(0);
    }
    let style = crate::gui::native_place::effective(style);
    let (border, top) = crate::gui::native_place::insets(style);
    let (width, height) = if width == DEFAULT || height == DEFAULT {
        (640, 480)
    } else {
        ((width as i32).max(60) - 2 * border, (height as i32).max(60) - top - border)
    };
    let id = native::create(owner, title, width, height, 0, background);
    if id == 0 {
        return Some(0);
    }
    native::with(id, |w| {
        w.place.style = style;
        if x != DEFAULT {
            (w.place.x, w.place.y) = (x as i32 + border, y as i32 + top);
        }
    });
    let win16 = call.process.win16.as_mut()?;
    win16.windows.slots.push((id, procedure));
    let handle = HWND + win16.windows.slots.len() as u16 - 1;
    // CREATESTRUCT: parameter, instance, menu, parent, height, width, y, x, style, name, class, extended style
    let at = Far { segment: win16.scratch, offset: 0 };
    let mut create = [0u8; 34];
    create[0..4].copy_from_slice(&parameter.to_le_bytes());
    create[4..6].copy_from_slice(&kernel::INSTANCE.to_le_bytes());
    for (n, value) in [(10, height as u16), (12, width as u16), (14, y as u16), (16, x as u16)] {
        create[n..n + 2].copy_from_slice(&value.to_le_bytes());
    }
    create[18..22].copy_from_slice(&style.to_le_bytes());
    for (n, far) in [(22, title_at), (26, class_at)] {
        create[n..n + 4].copy_from_slice(&((far.segment as u32) << 16 | far.offset as u32).to_le_bytes());
    }
    call.write(at, &create)?;
    call.enter(procedure, (handle, WM_CREATE as u16, 0, (at.segment as u32) << 16), Some(handle));
    Some(handle as u32)
}

/// Closes the window; its procedure hears of it (WM_DESTROY) before the call that did it returns `result`.
fn destroy(call: &mut Call, handle: u16, result: u16) -> Option<u32> {
    let Some((id, procedure)) = call.process.win16.as_ref()?.windows.window(handle) else { return Some(0) };
    if native::peek(id, |_| ()).is_some() {
        native::close(id);
        call.enter(procedure, (handle, WM_DESTROY as u16, 0, 0), Some(result));
    }
    Some(result as u32)
}

fn destroy_window(call: &mut Call) -> Option<u32> {
    let handle = call.word(0)?;
    destroy(call, handle, 1)
}

fn default_procedure(call: &mut Call) -> Option<u32> {
    let (message, handle) = (call.word(6)? as u32, call.word(8)?);
    let Some((id, _)) = call.process.win16.as_ref()?.windows.window(handle) else { return Some(0) };
    match message {
        WM_CLOSE => return destroy(call, handle, 0),
        // what BeginPaint and EndPaint would do
        WM_PAINT => {
            native::with(id, paint);
        }
        _ => {}
    }
    Some(0)
}

/// The paint is taken: the class background is erased where asked for.
fn paint(w: &mut native::Native) {
    w.paint = false;
    if core::mem::take(&mut w.erase)
        && let Some(color) = w.background
    {
        w.fill(0, 0, w.width, w.height, color);
    }
}

fn post_quit(call: &mut Call) -> Option<u32> {
    let code = call.word(0)?;
    call.process.win16.as_mut()?.windows.quit = Some(code);
    Some(0)
}

/// The next message: (window handle, message, wparam, lparam); with `wait` it sleeps until there is one.
fn next_message(call: &mut Call, only: u16, wait: bool) -> Option<Option<(u16, u16, u16, u32)>> {
    let owner = call.process.id;
    let filter = call.process.win16.as_ref()?.windows.window(only).map(|w| w.0);
    loop {
        if let Some((id, event)) = native::next_message(owner, filter, cpu::ticks()) {
            let handle = call.process.win16.as_ref()?.windows.handle_of(id);
            return Some(Some((handle, event.message as u16, event.wparam as u16, event.lparam as u32)));
        }
        if let Some(code) = call.process.win16.as_ref()?.windows.quit {
            return Some(Some((0, WM_QUIT as u16, code, 0)));
        }
        if !wait {
            return Some(None);
        }
        // Ctrl+C: the program is ended when the call returns
        if call.process.interrupted() {
            return Some(Some((0, WM_QUIT as u16, 0, 0)));
        }
        call.process.own.unlock();
        task::wait(task::message_key(owner), 1);
        call.process.own.lock();
    }
}

/// MSG: window, message, wparam (words), lparam, time, pointer (two words each).
fn put_message(call: &mut Call, at: Far, (handle, message, wparam, lparam): (u16, u16, u16, u32)) -> Option<()> {
    let mut data = [0u8; 18];
    for (n, value) in [(0, handle), (2, message), (4, wparam)] {
        data[n..n + 2].copy_from_slice(&value.to_le_bytes());
    }
    data[6..10].copy_from_slice(&lparam.to_le_bytes());
    data[10..14].copy_from_slice(&tick_count(call)?.to_le_bytes());
    call.write(at, &data)
}

fn get_message(call: &mut Call) -> Option<u32> {
    let (only, at) = (call.word(4)?, call.far(6)?);
    let message = next_message(call, only, true)??;
    put_message(call, at, message)?;
    Some((message.1 as u32 != WM_QUIT) as u32)
}

fn peek_message(call: &mut Call) -> Option<u32> {
    let (only, at) = (call.word(6)?, call.far(8)?);
    let Some(message) = next_message(call, only, false)? else { return Some(0) };
    put_message(call, at, message)?;
    Some(1)
}

fn dispatch_message(call: &mut Call) -> Option<u32> {
    let at = call.far(0)?;
    let data: [u8; 10] = call.read(at)?;
    let word = |n: usize| u16::from_le_bytes([data[n], data[n + 1]]);
    let (handle, message, wparam) = (word(0), word(2), word(4));
    let lparam = u32::from_le_bytes([data[6], data[7], data[8], data[9]]);
    let Some((_, mut procedure)) = call.process.win16.as_ref()?.windows.window(handle) else { return Some(0) };
    // a timer with a function calls that one
    if message as u32 == WM_TIMER && lparam != 0 {
        procedure = Far::from(lparam);
    }
    call.enter(procedure, (handle, message, wparam, lparam), None);
    Some(0)
}

fn send_message(call: &mut Call) -> Option<u32> {
    let (lparam, wparam, message, handle) = (call.long(0)?, call.word(4)?, call.word(6)?, call.word(8)?);
    if let Some((_, procedure)) = call.process.win16.as_ref()?.windows.window(handle) {
        call.enter(procedure, (handle, message, wparam, lparam), None);
    }
    Some(0)
}

fn post_message(call: &mut Call) -> Option<u32> {
    let (lparam, wparam, message) = (call.long(0)?, call.word(4)?, call.word(6)?);
    let Some((id, _)) = window(call, 8)? else { return Some(0) };
    native::post(id, message as u32, wparam as u64, lparam as u64);
    Some(1)
}

fn update_window(call: &mut Call) -> Option<u32> {
    let handle = call.word(0)?;
    let Some((id, procedure)) = call.process.win16.as_ref()?.windows.window(handle) else { return Some(0) };
    if native::peek(id, |w| w.paint) == Some(true) {
        call.enter(procedure, (handle, WM_PAINT as u16, 0, 0), Some(1));
    }
    Some(1)
}

fn invalidate(call: &mut Call) -> Option<u32> {
    let erase = call.word(0)? != 0;
    if let Some((id, _)) = window(call, 6)? {
        native::with(id, |w| (w.paint, w.erase) = (true, w.erase || erase));
    }
    Some(1)
}

/// The window's client area as a RECT.
fn area(id: u32) -> [u8; 8] {
    let (width, height) = native::peek(id, |w| (w.width, w.height)).unwrap_or((0, 0));
    let mut rect = [0u8; 8];
    rect[4..6].copy_from_slice(&(width as u16).to_le_bytes());
    rect[6..8].copy_from_slice(&(height as u16).to_le_bytes());
    rect
}

fn client_rect(call: &mut Call) -> Option<u32> {
    let at = call.far(0)?;
    if let Some((id, _)) = window(call, 4)? {
        call.write(at, &area(id))?;
    }
    Some(0)
}

fn begin_paint(call: &mut Call) -> Option<u32> {
    let (at, handle) = (call.far(0)?, call.word(4)?);
    let Some((id, _)) = call.process.win16.as_ref()?.windows.window(handle) else { return Some(0) };
    native::with(id, paint);
    // PAINTSTRUCT: device context, erase flag, rectangle, and what Windows keeps for itself
    let context = handle - HWND + HDC;
    let mut data = [0u8; 32];
    data[0..2].copy_from_slice(&context.to_le_bytes());
    data[4..12].copy_from_slice(&area(id));
    call.write(at, &data)?;
    Some(context as u32)
}

fn get_dc(call: &mut Call) -> Option<u32> {
    let handle = call.word(0)?;
    let found = call.process.win16.as_ref()?.windows.window(handle);
    Some(found.map_or(0, |_| (handle - HWND + HDC) as u32))
}

fn set_window_text(call: &mut Call) -> Option<u32> {
    let at = call.far(0)?;
    let title = call.text(at)?;
    if let Some((id, _)) = window(call, 4)? {
        native::with(id, |w| w.title = title);
    }
    Some(0)
}

fn set_timer(call: &mut Call) -> Option<u32> {
    let (procedure, ms, timer) = (call.long(0)?, call.word(4)?, call.word(6)?);
    let Some((id, _)) = window(call, 8)? else { return Some(0) };
    let interval = (ms.max(10) as u64 * cpu::TIMER_HZ / 1000).max(1);
    let timer = timer.max(1) as u64;
    native::with(id, |w| {
        w.timers.retain(|t| t.0 != timer);
        if w.timers.len() < 64 {
            w.timers.push((timer, interval, cpu::ticks() + interval, procedure as u64));
        }
    });
    Some(timer as u32)
}

fn kill_timer(call: &mut Call) -> Option<u32> {
    let timer = call.word(0)? as u64;
    if let Some((id, _)) = window(call, 2)? {
        native::with(id, |w| w.timers.retain(|t| t.0 != timer));
    }
    Some(1)
}
