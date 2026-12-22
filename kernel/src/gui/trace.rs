//! Status lines for the regression tests: with `gui trace` the desktop reports what it shows (menus opened,
//! mounts, message boxes, the clock) on the serial port, where the test driver reads them. Off by default.

use core::sync::atomic::{AtomicBool, Ordering};

static ON: AtomicBool = AtomicBool::new(false);

pub fn set(on: bool) {
    ON.store(on, Ordering::Relaxed);
}

pub fn on() -> bool {
    ON.load(Ordering::Relaxed)
}

/// One line on the serial port (not in the terminal window).
pub fn line(text: &str) {
    if on() {
        // a print on another CPU does not get between the characters: the tests look for the whole line
        let _console = crate::console::CONSOLE.lock();
        for b in text.bytes().chain(*b"\r\n") {
            crate::serial::put(b);
        }
    }
}
