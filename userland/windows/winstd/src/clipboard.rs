//! `winstd clipboard set <text>`, `winstd clipboard long` (more than a queue of keys holds) and `winstd clipboard get`: the clipboard of user32, which is DerpOS's.

use core::ffi::c_void;

const CF_UNICODETEXT: u32 = 13;
const GMEM_MOVEABLE: u32 = 2;

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn OpenClipboard(owner: isize) -> i32;
    fn CloseClipboard() -> i32;
    fn EmptyClipboard() -> i32;
    fn SetClipboardData(format: u32, memory: *mut c_void) -> *mut c_void;
    fn GetClipboardData(format: u32) -> *mut c_void;
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GlobalAlloc(flags: u32, size: usize) -> *mut c_void;
    fn GlobalLock(memory: *mut c_void) -> *mut u16;
    fn GlobalUnlock(memory: *mut c_void) -> i32;
}

fn set(text: &str) -> bool {
    let units: Vec<u16> = text.encode_utf16().chain([0]).collect();
    // SAFETY: the memory is as long as the units copied into it
    unsafe {
        let memory = GlobalAlloc(GMEM_MOVEABLE, units.len() * 2);
        let at = GlobalLock(memory);
        if at.is_null() || OpenClipboard(0) == 0 {
            return false;
        }
        at.copy_from_nonoverlapping(units.as_ptr(), units.len());
        GlobalUnlock(memory);
        let done = EmptyClipboard() != 0 && !SetClipboardData(CF_UNICODETEXT, memory).is_null();
        CloseClipboard() != 0 && done
    }
}

fn get() -> Option<String> {
    // SAFETY: the clipboard's text ends with a NUL
    unsafe {
        if OpenClipboard(0) == 0 {
            return None;
        }
        let memory = GetClipboardData(CF_UNICODETEXT);
        let at = if memory.is_null() { std::ptr::null_mut() } else { GlobalLock(memory) };
        let text = (!at.is_null()).then(|| {
            let length = (0..).take_while(|&i| *at.add(i) != 0).count();
            String::from_utf16_lossy(std::slice::from_raw_parts(at, length))
        });
        CloseClipboard();
        text
    }
}

/// Asking again and again takes no new memory.
fn same_memory() -> bool {
    // SAFETY: the clipboard is open while the handles are asked for
    unsafe {
        if OpenClipboard(0) == 0 {
            return false;
        }
        let first = GetClipboardData(CF_UNICODETEXT);
        let same = (0..1000).all(|_| GetClipboardData(CF_UNICODETEXT) == first);
        CloseClipboard() != 0 && same
    }
}

pub fn run(args: &[String]) {
    match args {
        [set_word, text] if set_word == "set" => println!("clipboard: set {}", set(text)),
        [long] if long == "long" => {
            let middle = format!("echo {}\n", "a".repeat(40)).repeat(12);
            println!("clipboard: set {}", set(&format!("echo headmark\n{middle}echo tailmark\n")))
        }
        _ => {
            println!("clipboard: got '{}'", get().unwrap_or_default());
            println!("clipboard: same memory {}", same_memory());
        }
    }
}
