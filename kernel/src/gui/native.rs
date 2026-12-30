//! Windows of programs (Win32 `CreateWindow`): a pixel buffer that the program draws into through the GDI
//! functions, a queue of events for the program's message loop, and the state the desktop needs to show it.
//! The desktop opens a window for every entry and sends it mouse and key events; the program's thread
//! (see `winapi.rs`) reads the events and draws.

pub use super::native_children::*;
use super::native_place::Place;
/// Slots of extra bytes of a window: DWLP_MSGRESULT, DWLP_DLGPROC, DWLP_USER, then derpbase.dll's end flag and result.
pub const DIALOG_SLOTS: usize = 5;
use crate::sync::Lock;
use crate::text;
use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU8, Ordering::Relaxed};

pub const WM_CREATE: u32 = 0x0001;
pub const WM_DESTROY: u32 = 0x0002;
pub const WM_SIZE: u32 = 0x0005;
pub const WM_PAINT: u32 = 0x000F;
pub const WM_CLOSE: u32 = 0x0010;
pub const WM_QUIT: u32 = 0x0012;
pub const WM_KEYDOWN: u32 = 0x0100;
pub const WM_KEYUP: u32 = 0x0101;
pub const WM_CHAR: u32 = 0x0102;
pub const WM_SYSKEYDOWN: u32 = 0x0104;
pub const WM_SYSCHAR: u32 = 0x0106;
pub const WM_TIMER: u32 = 0x0113;
pub const WM_MOUSEMOVE: u32 = 0x0200;
pub const WM_LBUTTONDOWN: u32 = 0x0201;
pub const WM_LBUTTONUP: u32 = 0x0202;

pub const WM_COMMAND: u32 = 0x0111;
/// For windows with `raw_keys`: wparam is the set 1 code of a key (0x100 for the extended ones), lparam 1 for down.
pub const WM_RAW_KEY: u32 = 0x8000;

pub struct Event {
    pub message: u32,
    pub wparam: u64,
    pub lparam: u64,
    /// Shift, Ctrl and Alt (the bits of `input::Mods`) held when it happened: what `GetKeyState` answers about it.
    pub mods: u8,
}

/// The modifiers of the key event the desktop is working on, 0 between events.
static KEY_MODS: AtomicU8 = AtomicU8::new(0);

pub fn set_key_mods(mods: u8) {
    KEY_MODS.store(mods, Relaxed);
}

impl Event {
    pub fn new(message: u32, wparam: u64, lparam: u64) -> Event {
        Event { message, wparam, lparam, mods: KEY_MODS.load(Relaxed) }
    }
}

/// What the device context of a window holds (every window has one, GetDC and BeginPaint give it out).
#[derive(Clone, Copy)]
pub struct Context {
    pub text: u32,
    pub background: u32,
    pub transparent: bool,
    pub brush: Option<u32>,
    pub pen: Option<u32>,
    pub at: (i32, i32),
}

pub struct Native {
    pub id: u32,
    pub owner: u32, // process id
    pub title: String,
    pub width: i32,
    pub height: i32,
    pub pixels: Vec<u32>,
    pub events: VecDeque<Event>,
    pub paint: bool,        // needs a WM_PAINT
    pub raw_mouse: bool,    // asked for WM_INPUT (RegisterRawInputDevices)
    pub raw_keys: bool,     // wants every key as WM_RAW_KEY (a virtual machine)
    pub cursor: (i32, i32), // where the pointer was last seen in the window (GetCursorPos)
    pub clip: bool,         // holds the pointer inside while it is the top window (ClipCursor)
    pub closed: bool,
    pub wndproc: u64,
    pub userdata: u64,
    pub background: Option<u32>, // the class background, erased when a paint begins
    pub context: Context,
    pub timers: Vec<(u64, u64, u64, u64)>, // id, interval in ticks, next tick, timer function
    pub children: Vec<Child>,
    pub pressed: Option<usize>,   // the button held down by the mouse
    pub focus: Option<usize>,     // the control that gets the keys
    pub cues: bool,               // the focus was moved by the keyboard: it is marked
    pub disabled: bool,           // EnableWindow(FALSE): no keys, clicks or commands
    pub owner_window: u32,        // the window this one belongs to (a dialog's owner), 0 for none
    pub hidden: bool,             // a memory device context (CreateCompatibleDC): never shown, no messages
    pub bitmap: u64,              // the bitmap selected into a memory device context
    pub dib: Option<(u64, bool)>, // a DIB section is selected: its memory and whether the first row is the top one
    pub erase: bool,              // the next paint sends WM_ERASEBKGND
    pub shown: bool,              // shown once: the first showing sends WM_SIZE and WM_MOVE
    pub system: bool,             // a box of the kernel's for the program: its events are not the program's messages
    pub place: Place,             // style and position (native_place.rs)
    pub menu: u64,                // the menu of the bar (native_menu.rs), 0 for none
    pub thread: u32,              // the thread that made the window: only it gets the messages
    pub dialog: [u64; DIALOG_SLOTS],
}

static TABLE: Lock<Vec<Native>> = Lock::new(Vec::new());
/// What one program may have open at once.
const WINDOWS_PER_PROGRAM: usize = 64;
/// Memory device contexts one program may have at once.
const MEMORY_PER_PROGRAM: usize = 256;
const PIXELS_PER_PROGRAM: usize = 24 * 1024 * 1024;
/// Counts every change of a window, so that the desktop redraws.
static VERSION: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static NEXT: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(1);

/// A program may give any coordinate: kept where sums and differences of them fit.
pub fn near(v: i32) -> i32 {
    v.clamp(-32768, 32767)
}

/// Is this a memory device context (never a window)?
pub fn is_hidden(id: u32) -> bool {
    TABLE.lock().iter().any(|w| w.id == id && !w.closed && w.hidden)
}

/// Takes what waits for the window, without counting as a change; `None` if it was closed.
pub fn take_events(id: u32) -> Option<VecDeque<Event>> {
    TABLE.lock().iter_mut().find(|w| w.id == id && !w.closed).map(|w| core::mem::take(&mut w.events))
}

/// The program that made the window.
pub fn owner(id: u32) -> Option<u32> {
    TABLE.lock().iter().find(|w| w.id == id && !w.closed).map(|w| w.owner)
}

pub fn create(owner: u32, title: String, width: i32, height: i32, wndproc: u64, background: Option<u32>) -> u32 {
    make(owner, title, (width.clamp(16, 4096), height.clamp(16, 4096)), wndproc, background, false)
}

/// A memory device context of a program: a surface like a window's that the desktop never shows.
pub fn create_memory(owner: u32, width: i32, height: i32) -> u32 {
    make(owner, String::new(), (width.clamp(1, 4096), height.clamp(1, 4096)), 0, None, true)
}

fn make(
    owner: u32,
    title: String,
    (width, height): (i32, i32),
    wndproc: u64,
    background: Option<u32>,
    hidden: bool,
) -> u32 {
    let Some(pixels) = surface(owner, (width * height) as usize, background.unwrap_or(0xFFFFFF), hidden) else {
        return 0;
    };
    let id = NEXT.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    let context =
        Context { text: 0, background: 0xFFFFFF, transparent: false, brush: Some(0xFFFFFF), pen: Some(0), at: (0, 0) };
    let window = Native {
        id,
        owner,
        title,
        width,
        height,
        pixels,
        events: VecDeque::new(),
        paint: !hidden,
        closed: false,
        wndproc,
        userdata: 0,
        background,
        context,
        timers: Vec::new(),
        children: Vec::new(),
        pressed: None,
        focus: None,
        cues: false,
        disabled: false,
        owner_window: 0,
        hidden,
        bitmap: 0,
        dib: None,
        erase: !hidden,
        shown: false,
        system: false,
        place: Place::default(),
        raw_mouse: false,
        raw_keys: false,
        clip: false,
        cursor: (0, 0),
        menu: 0,
        dialog: [0; DIALOG_SLOTS],
        thread: crate::task::current_tid(),
    };
    let mut table = TABLE.lock();
    // until the program says otherwise, windows are placed in a cascade
    let n = table.iter().filter(|w| !w.hidden && !w.closed).count() as i32;
    let mut window = window;
    (window.place.x, window.place.y) = (122 + 30 * n, 84 + 30 * n);
    table.push(window);
    id
}

/// Something of a window changed that lies outside its entry here (a menu): the desktop draws again.
pub fn touch() {
    VERSION.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
}

pub fn version() -> u64 {
    VERSION.load(core::sync::atomic::Ordering::Relaxed)
}

/// Room for the pixels of a new window of the program; `None` if it has had its share or memory is short.
fn surface(owner: u32, size: usize, color: u32, hidden: bool) -> Option<Vec<u32>> {
    let (count, memory, used) =
        TABLE.lock().iter().filter(|w| w.owner == owner && !w.closed).fold((0, 0, 0), |(count, memory, used), w| {
            (count + !w.hidden as usize, memory + w.hidden as usize, used + w.pixels.len())
        });
    if (!hidden && count >= WINDOWS_PER_PROGRAM)
        || (hidden && memory >= MEMORY_PER_PROGRAM)
        || used + size > PIXELS_PER_PROGRAM
        || crate::mem::spare() / 4 < size
    {
        return None;
    }
    let mut pixels = Vec::new();
    pixels.try_reserve_exact(size).ok()?;
    pixels.resize(size, color);
    Some(pixels)
}

/// A new surface of `size` pixels in place of one of `old` pixels, if the program's share allows it.
pub fn replacement(owner: u32, old: usize, size: usize, color: u32) -> Option<Vec<u32>> {
    let used: usize = TABLE.lock().iter().filter(|w| w.owner == owner && !w.closed).map(|w| w.pixels.len()).sum();
    if used.saturating_sub(old) + size > PIXELS_PER_PROGRAM || crate::mem::spare() / 4 < size {
        return None;
    }
    let mut pixels = Vec::new();
    pixels.try_reserve_exact(size).ok()?;
    pixels.resize(size, color);
    Some(pixels)
}

/// Looks at the window without counting it as a change (nothing to redraw).
pub fn peek<R>(id: u32, act: impl FnOnce(&Native) -> R) -> Option<R> {
    TABLE.lock().iter().find(|w| w.id == id && !w.closed).map(act)
}

/// Posts a message of which only the newest one matters (position and size).
pub fn post_latest(id: u32, message: u32, wparam: u64, lparam: u64) {
    with(id, |w| {
        w.events.retain(|e| e.message != message);
        if w.events.len() < 256 {
            w.events.push_back(Event::new(message, wparam, lparam));
            crate::task::wake(crate::task::message_key(w.owner));
        }
    });
}

/// Runs `act` on the window if it exists and is not closed.
pub fn with<R>(id: u32, act: impl FnOnce(&mut Native) -> R) -> Option<R> {
    let mut table = TABLE.lock();
    let window = table.iter_mut().find(|w| w.id == id && !w.closed)?;
    // a memory context is never shown: drawing into it does not make the desktop paint again
    if !window.hidden {
        VERSION.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    }
    Some(act(window))
}

pub fn post(id: u32, message: u32, wparam: u64, lparam: u64) {
    with(id, |w| {
        // movements pile up while the program is busy: only the last one counts
        if message == WM_MOUSEMOVE
            && let Some(at) = last_movement(&w.events, WM_MOUSEMOVE)
        {
            w.events.remove(at);
        }
        if w.events.len() < 256 {
            w.events.push_back(Event::new(message, wparam, lparam));
            crate::task::wake(crate::task::message_key(w.owner));
        }
    });
}

/// Where the newest message of this kind waits, if only movement (the other kind of it) came after it: so a program
/// that does not read for a while never fills its queue with movement and loses a key release.
pub fn last_movement(events: &VecDeque<Event>, message: u32) -> Option<usize> {
    let movement = |m| m == WM_MOUSEMOVE || m == super::native_mouse::WM_INPUT;
    let newest = events.iter().enumerate().rev().take_while(|(_, e)| movement(e.message));
    newest.into_iter().find(|(_, e)| e.message == message).map(|(at, _)| at)
}

/// The mouse in the window at (x, y): a button takes the press and answers the release with WM_COMMAND; everything else
/// goes to the window procedure as the mouse message `message`.
pub fn mouse(id: u32, message: u32, wparam: u64, x: i32, y: i32) {
    let point = ((y as u64 & 0xFFFF) << 16) | (x as u64 & 0xFFFF);
    let hit = with(id, |w| {
        w.cursor = (x, y);
        let over = child_at(w, x, y);
        if message == WM_LBUTTONDOWN {
            w.cues = false;
        }
        // an open drop-down list lies over everything else
        if message == WM_LBUTTONDOWN && super::native_common::press_dropped(w, x, y) {
            return true;
        }
        match (message, over) {
            (WM_LBUTTONDOWN, Some(index)) => {
                press_child(w, index, y);
                true
            }
            (WM_LBUTTONDOWN, None) => {
                w.focus = None;
                false
            }
            (WM_LBUTTONUP, _) if w.pressed.is_some() => {
                release_child(w, over);
                true
            }
            _ => false,
        }
    });
    if hit != Some(true) {
        post(id, message, wparam, point);
    }
}

/// The windows the desktop shows: id, title, size. Closed windows are dropped from the table here.
pub fn list() -> Vec<(u32, String, i32, i32)> {
    let mut table = TABLE.lock();
    table.retain(|w| !w.closed);
    table.iter().filter(|w| !w.hidden).map(|w| (w.id, w.title.clone(), w.width, w.height)).collect()
}

/// Copies the window's pixels (row by row, `copy` gets the row number and the pixels).
pub fn pixels(id: u32, mut copy: impl FnMut(i32, &[u32])) {
    let table = TABLE.lock();
    if let Some(w) = table.iter().find(|w| w.id == id) {
        for (y, row) in w.pixels.chunks(w.width as usize).enumerate() {
            copy(y as i32, row);
        }
    }
}

/// The program ended (or destroyed the window): the desktop closes it.
pub fn close(id: u32) {
    if let Some(w) = TABLE.lock().iter_mut().find(|w| w.id == id) {
        w.closed = true;
        w.pixels = Vec::new(); // the entry stays until the desktop has seen it
    }
}

/// Runs `act` on every open window of a program.
pub fn of_process(owner: u32, mut act: impl FnMut(&mut Native)) {
    TABLE.lock().iter_mut().filter(|w| w.owner == owner && !w.closed).for_each(&mut act);
}

/// A thread ended: its windows go with it, nothing would read their messages. Memory contexts stay.
pub fn close_thread(owner: u32, thread: u32) {
    for w in TABLE.lock().iter_mut().filter(|w| w.owner == owner && w.thread == thread && !w.hidden && !w.closed) {
        w.closed = true;
        w.pixels = Vec::new();
    }
    touch();
}

pub fn close_all(owner: u32) {
    super::native_menu::close_all(owner);
    for w in TABLE.lock().iter_mut().filter(|w| w.owner == owner) {
        w.closed = true;
        w.pixels = Vec::new();
    }
}

/// The next message for a program: an event of one of its windows, a timer that is due, or a paint request.
/// Returns the window and the message. As on Windows, a thread gets the messages of the windows it made.
pub fn next_message(owner: u32, filter: Option<u32>, now: u64) -> Option<(u32, Event)> {
    let thread = crate::task::current_tid();
    let mut table = TABLE.lock();
    let mine = |w: &Native| {
        w.owner == owner && w.thread == thread && !w.closed && !w.system && filter.is_none_or(|f| f == w.id)
    };
    for w in table.iter_mut().filter(|w| mine(w)) {
        if let Some(event) = w.events.pop_front() {
            return Some((w.id, event));
        }
    }
    for w in table.iter_mut().filter(|w| mine(w)) {
        for timer in w.timers.iter_mut() {
            if now >= timer.2 {
                timer.2 = now + timer.1;
                return Some((w.id, Event::new(WM_TIMER, timer.0, timer.3)));
            }
        }
    }
    for w in table.iter_mut().filter(|w| mine(w)) {
        if w.paint {
            return Some((w.id, Event::new(WM_PAINT, 0, 0)));
        }
    }
    None
}

impl Native {
    pub fn fill(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, color: u32) {
        let (x0, x1) = (x0.max(0), x1.min(self.width));
        if x0 >= x1 {
            return;
        }
        for y in y0.max(0)..y1.min(self.height) {
            let row = (y * self.width) as usize;
            self.pixels[row + x0 as usize..row + x1 as usize].fill(color);
        }
    }

    pub fn pixel(&mut self, x: i32, y: i32, color: u32) {
        if x >= 0 && y >= 0 && x < self.width && y < self.height {
            self.pixels[(y * self.width + x) as usize] = color;
        }
    }

    pub fn line(&mut self, from: (i32, i32), to: (i32, i32), color: u32) {
        let (mut x, mut y) = (near(from.0), near(from.1));
        let to = (near(to.0), near(to.1));
        let (dx, dy) = ((to.0 - x).abs(), -(to.1 - y).abs());
        let (sx, sy) = (if x < to.0 { 1 } else { -1 }, if y < to.1 { 1 } else { -1 });
        let mut error = dx + dy;
        // as on Windows, the end point is not drawn
        for _ in 0..8192 {
            if (x, y) == to {
                break;
            }
            self.pixel(x, y, color);
            let doubled = 2 * error;
            if doubled >= dy {
                error += dy;
                x += sx;
            }
            if doubled <= dx {
                error += dx;
                y += sy;
            }
        }
    }

    /// Text in the 8x16 font; the background is painted unless the context is transparent.
    pub fn text(&mut self, x: i32, y: i32, chars: impl IntoIterator<Item = char>) {
        let context = self.context;
        let (x, y) = (near(x), near(y));
        let mut column = 0;
        for c in chars {
            let g = text::glyph(c);
            if g.cells == 0 {
                continue;
            }
            let left = x + column * 8;
            let width = g.cells as i32 * 8;
            if !context.transparent {
                self.fill(left, y, left + width, y + 16, context.background);
            }
            for row in 0..16 {
                for dx in 0..width as usize {
                    if g.pixel(dx, row) {
                        self.pixel(left + dx as i32, y + row as i32, context.text);
                    }
                }
            }
            column += g.cells as i32;
        }
    }
}

/// The columns a text takes in the 8x16 font.
pub fn columns(chars: impl IntoIterator<Item = char>) -> i32 {
    chars.into_iter().map(|c| text::glyph(c).cells as i32).sum()
}

/// A key typed in the window of program `id`: first the program's own key hook, then as the messages a Windows
/// program expects (`WM_KEYDOWN` with a virtual key code, `WM_CHAR` with the character).
pub fn key_input(id: u32, c: char) {
    if key(id, c) {
        return;
    }
    let vk = super::native_keys::vk(c);
    let typed = !c.is_control() || matches!(c, '\r' | '\x08' | '\t');
    // both at once: a DOS program takes the character together with the key, and would miss it if it came later
    with(id, |w| {
        let down = (vk != 0).then_some((WM_KEYDOWN, vk as u64));
        // cursor and function keys are private use characters, which type nothing in a Windows program
        let private = w.owner != 0 && ('\u{E000}'..='\u{F8FF}').contains(&c);
        let char = (typed && !private).then_some((WM_CHAR, c as u64));
        for (message, wparam) in down.into_iter().chain(char) {
            if w.events.len() < 256 {
                w.events.push_back(Event::new(message, wparam, 1));
            }
        }
        crate::task::wake(crate::task::message_key(w.owner));
    });
}
