//! Windows of programs (Win32 `CreateWindow`): a pixel buffer that the program draws into through the GDI
//! functions, a queue of events for the program's message loop, and the state the desktop needs to show it.
//! The desktop opens a window for every entry and sends it mouse and key events; the program's thread
//! (see `winapi.rs`) reads the events and draws.

use crate::sync::Lock;
use crate::text;
use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;

pub const WM_CREATE: u32 = 0x0001;
pub const WM_DESTROY: u32 = 0x0002;
pub const WM_SIZE: u32 = 0x0005;
pub const WM_PAINT: u32 = 0x000F;
pub const WM_CLOSE: u32 = 0x0010;
pub const WM_QUIT: u32 = 0x0012;
pub const WM_KEYDOWN: u32 = 0x0100;
pub const WM_KEYUP: u32 = 0x0101;
pub const WM_CHAR: u32 = 0x0102;
pub const WM_TIMER: u32 = 0x0113;
pub const WM_MOUSEMOVE: u32 = 0x0200;
pub const WM_LBUTTONDOWN: u32 = 0x0201;
pub const WM_LBUTTONUP: u32 = 0x0202;

/// A control inside a window (class BUTTON or STATIC): the desktop draws it, a click on a button sends WM_COMMAND.
pub struct Child {
    pub handle: u64,
    pub control: u64, // the id the program gave it (the menu argument of CreateWindowEx)
    pub kind: u8,     // 0 static text, 1 button, 2 edit, 3 check box
    pub checked: bool,
    pub rect: (i32, i32, i32, i32), // x, y, width, height
    pub text: String,
}

pub const WM_COMMAND: u32 = 0x0111;

pub struct Event {
    pub message: u32,
    pub wparam: u64,
    pub lparam: u64,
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
    pub cursor: (i32, i32), // where the pointer was last seen in the window (GetCursorPos)
    pub clip: bool,         // holds the pointer inside while it is the top window (ClipCursor)
    pub closed: bool,
    pub wndproc: u64,
    pub userdata: u64,
    pub background: Option<u32>, // the class background, erased when a paint begins
    pub context: Context,
    pub timers: Vec<(u64, u64, u64, u64)>, // id, interval in ticks, next tick, timer function
    pub children: Vec<Child>,
    pub pressed: Option<usize>, // the button held down by the mouse
    pub focus: Option<usize>,   // the edit that gets the keys
    pub hidden: bool,           // a memory device context (CreateCompatibleDC): never shown, no messages
    pub bitmap: u64,            // the bitmap selected into a memory device context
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
        hidden,
        bitmap: 0,
        raw_mouse: false,
        clip: false,
        cursor: (0, 0),
    };
    TABLE.lock().push(window);
    id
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
            w.events.push_back(Event { message, wparam, lparam });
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
    let table = TABLE.lock();
    table
        .iter()
        .find(|w| w.id == id)
        .map(|w| {
            w.children
                .iter()
                .enumerate()
                .map(|(i, c)| (c.rect, c.text.clone(), c.kind, w.pressed == Some(i) || w.focus == Some(i), c.checked))
                .collect()
        })
        .unwrap_or_default()
}

/// The mouse in the window at (x, y): a button takes the press and answers the release with WM_COMMAND; everything else
/// goes to the window procedure as the mouse message `message`.
pub fn mouse(id: u32, message: u32, wparam: u64, x: i32, y: i32) {
    let point = ((y as u64 & 0xFFFF) << 16) | (x as u64 & 0xFFFF);
    let hit = with(id, |w| {
        w.cursor = (x, y);
        let over = w.children.iter().position(|c| {
            c.kind != 0 && x >= c.rect.0 && y >= c.rect.1 && x < c.rect.0 + c.rect.2 && y < c.rect.1 + c.rect.3
        });
        match message {
            WM_LBUTTONDOWN if over.is_some() => {
                if w.children[over.unwrap()].kind == 2 {
                    w.focus = over;
                } else {
                    w.pressed = over;
                }
                true
            }
            WM_LBUTTONDOWN => {
                w.focus = None;
                false
            }
            WM_LBUTTONUP if w.pressed.is_some() => {
                let pressed = w.pressed.take();
                if pressed == over {
                    let child = &mut w.children[pressed.unwrap()];
                    if child.kind == 3 {
                        child.checked = !child.checked;
                    }
                    let (control, handle) = (child.control, child.handle);
                    if w.events.len() < 256 {
                        w.events.push_back(Event { message: WM_COMMAND, wparam: control & 0xFFFF, lparam: handle });
                        crate::task::wake(crate::task::message_key(w.owner));
                    }
                }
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

pub fn close_all(owner: u32) {
    for w in TABLE.lock().iter_mut().filter(|w| w.owner == owner) {
        w.closed = true;
        w.pixels = Vec::new();
    }
}

/// The next message for a program: an event of one of its windows, a timer that is due, or a paint request.
/// Returns the window and the message.
pub fn next_message(owner: u32, filter: Option<u32>, now: u64) -> Option<(u32, Event)> {
    let mut table = TABLE.lock();
    let mine = |w: &Native| w.owner == owner && !w.closed && filter.is_none_or(|f| f == w.id);
    for w in table.iter_mut().filter(|w| mine(w)) {
        if let Some(event) = w.events.pop_front() {
            return Some((w.id, event));
        }
    }
    for w in table.iter_mut().filter(|w| mine(w)) {
        for timer in w.timers.iter_mut() {
            if now >= timer.2 {
                timer.2 = now + timer.1;
                return Some((w.id, Event { message: WM_TIMER, wparam: timer.0, lparam: timer.3 }));
            }
        }
    }
    for w in table.iter_mut().filter(|w| mine(w)) {
        if w.paint {
            return Some((w.id, Event { message: WM_PAINT, wparam: 0, lparam: 0 }));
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
        for _ in 0..8192 {
            self.pixel(x, y, color);
            if (x, y) == to {
                break;
            }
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
        let char = typed.then_some((WM_CHAR, c as u64));
        for (message, wparam) in down.into_iter().chain(char) {
            if w.events.len() < 256 {
                w.events.push_back(Event { message, wparam, lparam: 1 });
            }
        }
        crate::task::wake(crate::task::message_key(w.owner));
    });
}
