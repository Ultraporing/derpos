//! What another program must not get done: drawing far outside a window, and touching a window that is not its own.

use std::ffi::c_void;

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetDC(hwnd: isize) -> isize;
    fn IsWindow(hwnd: isize) -> i32;
    fn GetWindowTextLengthW(hwnd: isize) -> i32;
    fn SetWindowTextW(hwnd: isize, text: *const u16) -> i32;
    fn CreateWindowExW(
        ex: u32,
        class: *const u16,
        title: *const u16,
        style: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        parent: isize,
        menu: isize,
        instance: isize,
        param: *const u8,
    ) -> isize;
    fn FillRect(dc: isize, rect: *const [i32; 4], brush: usize) -> i32;
    fn DrawTextW(dc: isize, text: *const u16, length: i32, rect: *mut [i32; 4], format: u32) -> i32;
}

#[link(name = "gdi32", kind = "raw-dylib")]
unsafe extern "system" {
    fn Rectangle(dc: isize, left: i32, top: i32, right: i32, bottom: i32) -> i32;
    fn MoveToEx(dc: isize, x: i32, y: i32, old: *const c_void) -> i32;
    fn LineTo(dc: isize, x: i32, y: i32) -> i32;
    fn SetPixel(dc: isize, x: i32, y: i32, color: u32) -> u32;
    fn TextOutW(dc: isize, x: i32, y: i32, text: *const u16, length: i32) -> i32;
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// Draws with the largest and smallest coordinates there are, then lets a second program try its window.
pub fn run(hwnd: isize) {
    const MIN: i32 = i32::MIN;
    const MAX: i32 = i32::MAX;
    let (mut text, class) = (wide("far away"), wide("static"));
    text.truncate(8);
    unsafe {
        let dc = GetDC(hwnd);
        for (from, to) in [(MIN, MAX), (MAX, MIN), (MIN, MIN), (MAX, MAX)] {
            FillRect(dc, &[from, from, to, to], 1);
            Rectangle(dc, from, from, to, to);
            MoveToEx(dc, from, from, std::ptr::null());
            LineTo(dc, to, to);
            SetPixel(dc, from, to, 0);
            TextOutW(dc, from, to, text.as_ptr(), 8);
            for format in [0, 1, 2, 4] {
                DrawTextW(dc, text.as_ptr(), 8, &mut [from, from, to, to], format);
            }
            CreateWindowExW(
                0,
                class.as_ptr(),
                text.as_ptr(),
                0x5000_0000,
                from,
                to,
                to,
                to,
                hwnd,
                20,
                0,
                std::ptr::null(),
            );
        }
    }
    let status = std::process::Command::new("winstd.exe").args(["poke", &hwnd.to_string()]).status();
    let refused = status.is_ok_and(|s| s.success());
    println!("gui: extreme coordinates survived, foreign window {}", if refused { "refused" } else { "NOT REFUSED" });
}

/// The second program: the window is somebody else's.
pub fn foreign(hwnd: &str) -> ! {
    let hwnd: isize = hwnd.parse().unwrap_or(0);
    let text = wide("taken over");
    let touched = unsafe {
        IsWindow(hwnd) != 0
            || GetWindowTextLengthW(hwnd) != 0
            || SetWindowTextW(hwnd, text.as_ptr()) != 0
            || GetDC(hwnd) != 0
    };
    std::process::exit(touched as i32)
}

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn DestroyWindow(hwnd: isize) -> i32;
}

/// More window pixels than there is memory: the system says no at some point and goes on.
pub fn windows() {
    let (class, title) = (wide("DerpGui"), wide("big"));
    let mut made = Vec::new();
    for _ in 0..40 {
        let window = unsafe {
            CreateWindowExW(0, class.as_ptr(), title.as_ptr(), 0, 0, 0, 5000, 5000, 0, 0, 0, std::ptr::null())
        };
        if window != 0 {
            made.push(window);
        }
    }
    println!("gui: huge windows survived, some made {}, refused some {}", !made.is_empty(), made.len() < 40);
    for window in made {
        unsafe { DestroyWindow(window) };
    }
}
