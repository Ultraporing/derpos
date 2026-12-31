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

/// Ends the program with all its threads.
pub fn exit(code: i32) -> ! {
    loop {
        sys::call(number::EXIT_GROUP, [code as u64, 0, 0, 0, 0, 0]);
    }
}
