//! A visible window that says what it is told while the user maximises, resizes and drags it and turns the wheel
//! over it (`WM_SIZE`, `WM_MOVE`, `WM_MOUSEWHEEL`, `WM_ERASEBKGND`); the key q ends it.

use std::sync::atomic::{AtomicU32, Ordering};

#[repr(C)]
struct WndClass {
    size: u32,
    style: u32,
    wndproc: unsafe extern "system" fn(isize, u32, usize, isize) -> isize,
    class_extra: i32,
    window_extra: i32,
    instance: isize,
    icon: isize,
    cursor: isize,
    background: isize,
    menu: *const u16,
    class: *const u16,
    small: isize,
}

#[repr(C)]
struct Msg {
    hwnd: isize,
    message: u32,
    wparam: usize,
    lparam: isize,
    time: u32,
    pt: [i32; 2],
}

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn RegisterClassExW(class: *const WndClass) -> u16;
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
    fn GetMessageW(msg: *mut Msg, hwnd: isize, min: u32, max: u32) -> i32;
    fn DispatchMessageW(msg: *const Msg) -> isize;
    fn DefWindowProcW(hwnd: isize, message: u32, wparam: usize, lparam: isize) -> isize;
    fn PostQuitMessage(code: i32);
    fn DestroyWindow(hwnd: isize) -> i32;
    fn GetWindowRect(hwnd: isize, rect: *mut [i32; 4]) -> i32;
}

static ERASED: AtomicU32 = AtomicU32::new(0);

unsafe extern "system" fn procedure(hwnd: isize, message: u32, wparam: usize, lparam: isize) -> isize {
    let (low, high) = (lparam as u16 as i16, (lparam >> 16) as u16 as i16);
    unsafe {
        match message {
            3 => println!("sizes: move {low},{high}"),
            5 => println!("sizes: size {low}x{high} kind {wparam}"),
            0x20A => println!("sizes: wheel {} at {low},{high}", (wparam >> 16) as u16 as i16),
            0x14 => {
                ERASED.fetch_add(1, Ordering::Relaxed);
            }
            0x102 if wparam == 'q' as usize => {
                let mut rect = [0; 4];
                GetWindowRect(hwnd, &mut rect);
                println!("sizes: end {rect:?} erased {}", ERASED.load(Ordering::Relaxed) >= 2);
                DestroyWindow(hwnd);
            }
            2 => PostQuitMessage(0),
            _ => {}
        }
        DefWindowProcW(hwnd, message, wparam, lparam)
    }
}

pub fn run() {
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (class, title) = (wide("DerpSizes"), wide("sizes"));
    let description = WndClass {
        size: size_of::<WndClass>() as u32,
        style: 0,
        wndproc: procedure,
        class_extra: 0,
        window_extra: 0,
        instance: 0,
        icon: 0,
        cursor: 0,
        background: 6,
        menu: std::ptr::null(),
        class: class.as_ptr(),
        small: 0,
    };
    unsafe {
        RegisterClassExW(&description);
        let visible = 0x10CF_0000;
        let hwnd =
            CreateWindowExW(0, class.as_ptr(), title.as_ptr(), visible, 100, 100, 416, 239, 0, 0, 0, std::ptr::null());
        if hwnd == 0 {
            println!("sizes: no window");
            return;
        }
        let mut msg: Msg = std::mem::zeroed();
        while GetMessageW(&mut msg, 0, 0, 0) > 0 {
            DispatchMessageW(&msg);
        }
    }
}
