//! DerpScript: files ending in `.ds` with one shell command per line (see docs/derpscript.md). Every line goes
//! through the shell's one dispatcher (`shell::execute_expanded`), so scripts have exactly the rights of typed
//! commands, and so has whatever gate is put in front of the dispatcher later.

mod builtins;
mod condition;
mod exec;
mod here;
mod interrupt;
mod parse;
mod pattern;

pub use builtins::run as run_builtin;
#[allow(unused_imports)] // the public interface of the engine, not all of it has a caller yet
pub use exec::{Options, expand_typed, interruptible, run_file, run_text, running, running_on};
#[allow(unused_imports)] // called by the input layer for Ctrl+C
pub use interrupt::{clear as clear_interrupt, interrupted, request_interrupt, request_interrupt_on, watch, watched};
pub use pattern::selftest as pattern_selftest;
pub use pattern::{trim_prefix, trim_suffix};

use crate::console::SLOTS;
use core::sync::atomic::{AtomicI32, Ordering};

/// `$?` of every console.
static STATUS: [AtomicI32; SLOTS] = [const { AtomicI32::new(0) }; SLOTS];

/// The console of the caller, as an index.
fn vt() -> usize {
    (crate::task::console() as usize).min(SLOTS - 1)
}

/// The exit status of the last command: 0 is success. Commands that print an error call `fail`.
pub fn status() -> i32 {
    STATUS[vt()].load(Ordering::Relaxed)
}

pub fn set_status(code: i32) {
    STATUS[vt()].store(code, Ordering::Relaxed);
}

/// Marks the running command as failed.
pub fn fail() {
    set_status(1);
}

/// Is this file name a DerpScript (`.ds`, any case)?
pub fn is_script(name: &str) -> bool {
    let name = name.trim().trim_matches('"');
    name.len() > 3 && name.is_char_boundary(name.len() - 3) && name[name.len() - 3..].eq_ignore_ascii_case(".ds")
}
