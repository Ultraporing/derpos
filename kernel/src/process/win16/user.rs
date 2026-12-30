//! USER: window classes, windows on the desktop (those of the Windows layer, `gui/native.rs`), the message loop,
//! painting, timers and message boxes. Handles are small numbers of the kernel's own tables.

use super::api::{Call, Enter, Far, Function, function};
use super::dialog::Modal;
use super::resources::{self, Name};
use super::*;
use super::{controls, menus};
use crate::gui::native::{self, WM_CLOSE, WM_CREATE, WM_DESTROY, WM_PAINT};
use crate::gui::native_children as children;

pub(super) const API: &[Function] = &[
    function("USER", 1, "MESSAGEBOX", 12, message_box),
    function("USER", 5, "INITAPP", 2, one),
    function("USER", 10, "SETTIMER", 10, set_timer),
    function("USER", 12, "KILLTIMER", 4, kill_timer),
    function("USER", 13, "GETTICKCOUNT", 0, tick_count),
    function("USER", 33, "GETCLIENTRECT", 6, client_rect),
    function("USER", 22, "SETFOCUS", 2, set_focus),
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
    function("USER", 113, "TRANSLATEMESSAGE", 4, zero),
    function("USER", 124, "UPDATEWINDOW", 2, update_window),
    function("USER", 125, "INVALIDATERECT", 8, invalidate),
    function("USER", 173, "LOADCURSOR", 6, one),
    function("USER", 174, "LOADICON", 6, one),
];

pub(super) const HWND: u16 = 0x0100;
pub(super) const HDC: u16 = 0x0200;
/// Window classes and windows one program may have; only a dialog's slot is used again.
const CLASSES: usize = 64;
const SLOTS: usize = 64;
/// `CW_USEDEFAULT` of 16 bit Windows.
const DEFAULT: i16 = i16::MIN;

pub(super) struct Class {
    name: Vec<u8>,
    procedure: Far,
    background: Option<u32>,
    menu: Option<Name>,
}

/// What USER and GDI keep for a program.
#[derive(Default)]
pub(super) struct Windows {
    classes: Vec<Class>,
    /// By handle: the desktop's window (0: free) and its procedure.
    slots: Vec<(u32, Far)>,
    pub brushes: Vec<u32>,
    pub quit: Option<u16>,
    /// The menus of the Windows layer by handle (0: free).
    pub menus: Vec<u64>,
    /// The controls by handle.
    pub controls: Vec<controls::Control>,
    /// The modal dialogs that are open, the innermost last.
    pub modals: Vec<Modal>,
    /// The windows of modeless dialogs.
    pub modeless: Vec<u16>,
    /// Calls that are made again after their procedure (SS:SP), and the window to cancel then.
    pub waiting: Vec<((u16, u32), u32)>,
    /// The modifier keys of the message the program got last.
    pub mods: u8,
}

impl Windows {
    /// The desktop's window of a window handle.
    pub fn window(&self, handle: u16) -> Option<(u32, Far)> {
        self.slots.get(handle.checked_sub(HWND)? as usize).copied().filter(|s| s.0 != 0)
    }

    /// The desktop's window of a device context.
    pub fn context(&self, handle: u16) -> Option<u32> {
        Some(self.slots.get(handle.checked_sub(HDC)? as usize)?.0).filter(|&id| id != 0)
    }

    pub fn handle_of(&self, id: u32) -> u16 {
        self.slots.iter().position(|s| s.0 == id).map_or(0, |n| HWND + n as u16)
    }

    /// A handle for the desktop's window `id`; None if the program has had its share.
    pub fn add(&mut self, id: u32, procedure: Far) -> Option<u16> {
        let n = match self.slots.iter().position(|s| s.0 == 0) {
            Some(n) => {
                self.slots[n] = (id, procedure);
                n
            }
            None if self.slots.len() < SLOTS => {
                self.slots.push((id, procedure));
                self.slots.len() - 1
            }
            None => return None,
        };
        Some(HWND + n as u16)
    }

    /// Frees the handle of a window that is gone.
    pub fn remove(&mut self, handle: u16) {
        if let Some(slot) = handle.checked_sub(HWND).and_then(|n| self.slots.get_mut(n as usize)) {
            slot.0 = 0;
        }
    }

    pub fn is_dialog(&self, handle: u16) -> bool {
        self.is_modeless(handle) || self.modals.iter().any(|m| m.handle() == handle)
    }

    pub fn is_modeless(&self, handle: u16) -> bool {
        self.modeless.contains(&handle)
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

pub(super) fn tick_count(_: &mut Call) -> Option<u32> {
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
    let menu = far(18);
    let menu = match menu == Far::default() {
        true => None,
        false => Some(resources::name_at(call, menu)?),
    };
    let windows = &mut call.process.win16.as_mut()?.windows;
    let background = gdi::background(windows, word(16));
    windows.classes.push(Class { name, procedure: far(2), background, menu });
    Some(0xC000 + windows.classes.len() as u32 - 1)
}

/// CreateWindow(class, title, style, x, y, width, height, parent, menu, instance, parameter): top level windows, and
/// controls of the system's classes below them. A top level window's procedure gets WM_CREATE before the call returns.
fn create_window(call: &mut Call) -> Option<u32> {
    let parameter = call.long(0)?;
    let menu = call.word(6)?;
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
    if parent != 0 {
        let Some(name) = name else { return Some(0) };
        let Some((id, _)) = call.process.win16.as_ref()?.windows.window(parent) else { return Some(0) };
        let class: alloc::string::String = name.iter().map(|&b| b as char).collect();
        let rect = (x as i32, y as i32, (width as i32).max(1), (height as i32).max(1));
        return Some(controls::create(call, id, &class, style, menu, rect, title) as u32);
    }
    let owner = call.process.id;
    let windows = &call.process.win16.as_ref()?.windows;
    let class = match &name {
        Some(name) => windows.classes.iter().find(|c| c.name == *name),
        None => windows.classes.get(class_at.offset.wrapping_sub(0xC000) as usize),
    };
    let Some((procedure, background, class_menu)) = class.map(|c| (c.procedure, c.background, c.menu.as_ref())) else {
        return Some(0);
    };
    // the program's menu, else the class's
    let class_menu = class_menu.filter(|_| menu == 0).map(|m| match m {
        Name::Number(n) => Name::Number(*n),
        Name::Text(t) => Name::Text(t.clone()),
    });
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
    let Some(handle) = win16.windows.add(id, procedure) else {
        native::close(id);
        return Some(0);
    };
    // loaded once the window is there, which takes it along when it goes
    let menu = class_menu.map_or(menu, |name| menus::load(call, &name));
    let bar = menus::native(call, menu);
    if bar != 0 {
        crate::gui::native_place::set_menu(id, bar);
    }
    let win16 = call.process.win16.as_mut()?;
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
    call.enter(Enter::new(procedure, (handle, WM_CREATE as u16, 0, (at.segment as u32) << 16), Some(handle)));
    Some(handle as u32)
}

/// Closes the window; its procedure hears of it (WM_DESTROY) before the call that did it returns `result`.
fn destroy(call: &mut Call, handle: u16, result: u16) -> Option<u32> {
    let Some((id, procedure)) = call.process.win16.as_ref()?.windows.window(handle) else { return Some(0) };
    if native::peek(id, |_| ()).is_some() {
        menus::destroy_of(call, id);
        native::close(id);
        call.enter(Enter::new(procedure, (handle, WM_DESTROY as u16, 0, 0), Some(result)));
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
pub(super) fn paint(w: &mut native::Native) {
    w.paint = false;
    if core::mem::take(&mut w.erase)
        && let Some(color) = w.background
    {
        w.fill(0, 0, w.width, w.height, color);
    }
}

fn update_window(call: &mut Call) -> Option<u32> {
    let handle = call.word(0)?;
    let Some((id, procedure)) = call.process.win16.as_ref()?.windows.window(handle) else { return Some(0) };
    if native::peek(id, |w| w.paint) == Some(true) {
        call.enter(Enter::new(procedure, (handle, WM_PAINT as u16, 0, 0), Some(1)));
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
    let title = controls::text_of(call, at)?;
    let handle = call.word(4)?;
    controls::set_text(call, handle, title)
}

/// SetFocus of a control: it gets the keys of its window.
fn set_focus(call: &mut Call) -> Option<u32> {
    let handle = call.word(0)?;
    if let Some((window, control)) = controls::native_of(call, handle) {
        let index = children::children(window).iter().position(|(c, ..)| c.handle == control);
        native::with(window, |w| w.focus = index);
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
