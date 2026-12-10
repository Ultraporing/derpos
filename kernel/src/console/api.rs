//! The console's functions for the rest of the kernel that do not draw: capture, redirection, the cursor of
//! full-screen programs, desktop terminals, switching consoles.

use super::{CONSOLE, CONSOLES, mine};
use alloc::string::String;
use alloc::vec::Vec;

/// The rows of the screen written since the last call (first, one past the last); empty if none.
pub fn take_dirty() -> (usize, usize) {
    core::mem::replace(&mut CONSOLE.lock().dirty, (usize::MAX, 0))
}

/// Draws the text screen again from its shadow copy (after a program used the frame buffer).
pub fn repaint() {
    CONSOLE.lock().restore();
}

/// (video memory, width and height of the screen, stride, BGR), once there is a shadow buffer.
pub fn framebuffer() -> Option<(*mut u32, usize, usize, usize, bool)> {
    let c = CONSOLE.lock();
    (!c.fb.is_null() && !c.shadow.is_empty()).then(|| (c.fb, c.screen.0, c.screen.1, c.stride, c.bgr))
}

/// From now on output is collected as text instead of shown, until `redirect_end`.
pub fn redirect_start() {
    mine(|c| c.redirect = Some(String::new()));
}

pub fn redirect_end() -> String {
    mine(|c| c.redirect.take().unwrap_or_default())
}

pub fn capturing() -> bool {
    mine(|c| c.capture.is_some())
}

/// Stops drawing text (the serial mirror continues) until `end_capture`.
pub fn start_capture() {
    mine(|c| c.capture = Some(Vec::new()));
}

/// Output since the last call; '\x0C' means "clear".
pub fn take_capture() -> Vec<char> {
    mine(|c| {
        c.last_tag = NO_TERMINAL; // every chunk starts at the terminal in use
        c.capture.as_mut().map(core::mem::take).unwrap_or_default()
    })
}

/// Text rows of the screen.
pub fn rows() -> usize {
    CONSOLE.lock().height / 16
}

/// Text columns of the screen.
pub fn cols() -> usize {
    CONSOLE.lock().width / 8
}

/// Moves the cursor to a cell for a full-screen program (`edit`, `less`): the underline is drawn over what is
/// there. The cell the cursor leaves must be an empty one (the program draws a whole screen first).
pub fn goto(col: usize, row: usize) {
    mine(|c| {
        if c.fb.is_null() || c.shadow.is_empty() || c.capture.is_some() {
            return;
        }
        c.blank(false);
        c.cx = col.min((c.width / 8).saturating_sub(1));
        c.cy = row.min((c.height / 16).saturating_sub(1));
        let (fg, x0, y0) = (c.pixel(c.fg), c.cx * 8, c.cy * 16);
        for y in 14..16 {
            for x in 0..8 {
                c.set(x0 + x, y0 + y, fg);
            }
        }
    });
}

/// No particular terminal.
pub const NO_TERMINAL: u8 = 255;
/// In the captured text, a character from here on says: what follows is for terminal `c - TAG_BASE`.
pub const TAG_BASE: u32 = 0xE100;

static ORIGIN: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(NO_TERMINAL);

/// The desktop terminal that runs the command now; programs started in the background remember it.
pub fn set_origin(terminal: u8) {
    ORIGIN.store(terminal, core::sync::atomic::Ordering::Relaxed);
}

pub fn origin() -> u8 {
    ORIGIN.load(core::sync::atomic::Ordering::Relaxed)
}

/// Prints text that belongs to a desktop terminal (the output of a background program).
pub fn print_for(terminal: u8, text: &str) {
    print_to(None, terminal, text);
}

/// Prints text for console `vt` (None: the caller's), or for a desktop terminal: that goes to the desktop, which
/// runs on the console on the screen. For output made by a thread of another console (the input thread's `^C`).
pub fn print_to(vt: Option<u8>, terminal: u8, text: &str) {
    let mut c = CONSOLE.lock();
    let vt = match vt {
        _ if terminal != NO_TERMINAL && c.capture.is_some() => c.shown,
        Some(vt) => vt,
        None => crate::task::console(),
    };
    c.on(vt, |c| {
        c.tag = terminal;
        text.chars().for_each(|ch| c.put(ch));
        c.tag = NO_TERMINAL;
    });
}

/// Back to text mode: shows the screen as it was.
pub fn end_capture() {
    mine(|c| {
        c.capture = None;
        c.restore();
    });
}

pub fn put(c: char) {
    mine(|console| console.put(c));
}

/// Erases a character that took `cells` columns.
pub fn erase(cells: usize) {
    (0..cells).for_each(|_| put('\x08'));
}

/// The console on the screen (0 is console 1).
pub fn shown() -> u8 {
    CONSOLE.lock().shown
}

/// Has console `vt` been started (it has a screen of its own)?
pub fn started(vt: u8) -> bool {
    CONSOLE.lock().started(vt)
}

/// Puts console `vt` on the screen. Not while a desktop runs: it owns the screen until Ctrl+Alt+Q.
pub fn switch_to(vt: u8) -> Result<(), &'static str> {
    let mut c = CONSOLE.lock();
    if vt as usize >= CONSOLES {
        return Err("there are consoles 1 to 6");
    }
    if c.capture.is_some() {
        return Err("the desktop runs on this console: Ctrl+Alt+Q first");
    }
    c.show_vt(vt);
    Ok(())
}

/// Scrolls the screen back (`lines` > 0) or forward through the lines that went off the top.
pub fn scroll(lines: isize) {
    CONSOLE.lock().scroll_view(lines);
}

/// Text rows of the screen of the caller's console that scrolled back, for `tty`.
pub fn scrollback_lines() -> usize {
    mine(|c| c.back.len())
}
