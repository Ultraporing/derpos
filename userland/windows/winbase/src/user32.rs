//! What the modal loops need of user32, and the loop's one step.

#[repr(C)]
pub struct Msg {
    pub hwnd: isize,
    pub message: u32,
    pub wparam: usize,
    pub lparam: isize,
    pub time: u32,
    pub pt: [i32; 2],
}

pub const WM_PAINT: u32 = 0x000F;
pub const WM_QUIT: u32 = 0x0012;
pub const WM_COMMAND: u32 = 0x0111;

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    pub fn PeekMessageW(msg: *mut Msg, window: isize, min: u32, max: u32, remove: u32) -> i32;
    pub fn TranslateMessage(msg: *const Msg) -> i32;
    pub fn DispatchMessageW(msg: *const Msg) -> isize;
    pub fn PostMessageW(window: isize, message: u32, wparam: usize, lparam: isize) -> i32;
    pub fn SendMessageW(window: isize, message: u32, wparam: usize, lparam: isize) -> isize;
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    pub fn Sleep(milliseconds: u32);
}

pub enum Step {
    Served,
    Idle,
    Quit,
}

/// Serves one message of the thread's windows, so that they are painted and their timers run while something modal
/// waits. `filter` may take a message first (the keys of a dialog).
pub fn step(filter: impl FnOnce(&Msg) -> bool) -> Step {
    let mut msg = Msg { hwnd: 0, message: 0, wparam: 0, lparam: 0, time: 0, pt: [0; 2] };
    // SAFETY: the message is a local of the size Windows says
    unsafe {
        if PeekMessageW(&mut msg, 0, 0, 0, 1) == 0 {
            return Step::Idle;
        }
        // the quit request stays for the program's own loop
        if msg.message == WM_QUIT {
            return Step::Quit;
        }
        if !filter(&msg) {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        // a window procedure that never validates its window must not keep the processor busy
        if msg.message == WM_PAINT {
            Sleep(1);
        }
    }
    Step::Served
}
