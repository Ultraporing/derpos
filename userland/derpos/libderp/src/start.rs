//! Program start, arguments and exit.

use crate::sys::{self, number};
use core::sync::atomic::{AtomicPtr, Ordering};

static STACK: AtomicPtr<u64> = AtomicPtr::new(core::ptr::null_mut());

pub(crate) fn remember(stack: *mut u64) {
    STACK.store(stack, Ordering::Relaxed);
}

/// The words of the command line; the first one is the program.
pub struct Args {
    next: *const *const u8,
    left: u64,
}

impl Iterator for Args {
    type Item = &'static str;

    fn next(&mut self) -> Option<&'static str> {
        if self.left == 0 {
            return None;
        }
        self.left -= 1;
        // SAFETY: the kernel's argv holds `argc` pointers to zero terminated strings that stay for the whole run.
        unsafe {
            let text = *self.next;
            self.next = self.next.add(1);
            let mut length = 0;
            while *text.add(length) != 0 {
                length += 1;
            }
            Some(core::str::from_utf8(core::slice::from_raw_parts(text, length)).unwrap_or("?"))
        }
    }
}

pub fn args() -> Args {
    let stack = STACK.load(Ordering::Relaxed);
    if stack.is_null() {
        return Args { next: core::ptr::null(), left: 0 };
    }
    // SAFETY: the start-up stack is argc, then argv.
    unsafe { Args { next: stack.add(1).cast(), left: *stack } }
}

/// The kernel keeps at most this many files open besides the terminal.
const FILES_MAX: u64 = 64;

/// DerpOS stores a written file when it is closed, not when the program ends: close what is still open.
fn close_files() -> bool {
    let mut stored = true;
    for descriptor in 3..3 + FILES_MAX {
        let result = sys::call(number::CLOSE, [descriptor, 0, 0, 0, 0, 0]);
        if result < 0 && result != -9 {
            crate::eprintln!("exit: a written file could not be stored: {}", sys::Error(-result as i32));
            stored = false;
        }
    }
    stored
}

/// Ends the program with all its threads; open files are stored first, and a failure to
/// store one turns an exit code of 0 into 1.
pub fn exit(code: i32) -> ! {
    let code = if !close_files() && code == 0 { 1 } else { code };
    loop {
        sys::call(number::EXIT_GROUP, [code as u64, 0, 0, 0, 0, 0]);
    }
}
