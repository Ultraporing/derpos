//! Functions that change lists of the system, from several threads at once: DerpOS must keep its own tables whole.

use std::ffi::c_void;

#[repr(C)]
struct WindowClass {
    size: u32,
    style: u32,
    procedure: usize,
    class_extra: i32,
    window_extra: i32,
    pointers: [usize; 4], // instance, icon, cursor, background
    menu: *const u8,
    name: *const u8,
    small_icon: usize,
}

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn RegisterClassExA(class: *const WindowClass) -> u16;
}

#[link(name = "gdi32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CreateSolidBrush(color: u32) -> *mut c_void;
    fn DeleteObject(object: *mut c_void) -> i32;
}

pub fn run() {
    let threads: Vec<_> = (0..4)
        .map(|thread| {
            std::thread::spawn(move || {
                for i in 0..5000u32 {
                    let name = format!("race-{thread}-{i}\0");
                    let class = WindowClass {
                        size: size_of::<WindowClass>() as u32,
                        style: 0,
                        procedure: 0,
                        class_extra: 0,
                        window_extra: 0,
                        pointers: [0; 4],
                        menu: std::ptr::null(),
                        name: name.as_ptr(),
                        small_icon: 0,
                    };
                    unsafe {
                        RegisterClassExA(&class);
                        DeleteObject(CreateSolidBrush(i));
                    }
                }
            })
        })
        .collect();
    let joined = threads.into_iter().filter_map(|t| t.join().ok()).count();
    println!("race: done, {joined} threads");
}
