//! Writing tests: call `check` for everything that has to hold and return `finish()` from `main`. Run the program in
//! DerpOS with `testreport <program>` to get a report file for an issue. The report holds the test names (only
//! ASCII letters, digits, `_ - .`, at most 48) and ok or FAIL, nothing the program prints.

use crate::sys::{self, number};
use core::sync::atomic::{AtomicU32, Ordering};

static FAILED: AtomicU32 = AtomicU32::new(0);

/// Records one result.
pub fn check(name: &str, passed: bool) {
    crate::println!("{} {name}", if passed { "ok  " } else { "FAIL" });
    if !passed {
        FAILED.fetch_add(1, Ordering::Relaxed);
    }
    let length = name.len().min(48);
    sys::call(number::DERP_REPORT, [name.as_ptr() as u64, length as u64, passed as u64, 0, 0, 0]);
}

/// The exit code: 0 if every check passed.
pub fn finish() -> i32 {
    (FAILED.load(Ordering::Relaxed) != 0) as i32
}
