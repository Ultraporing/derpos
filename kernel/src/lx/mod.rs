//! Linux drivers as modules (#39): the modules are built by Linux's own build system and loaded unchanged. The
//! emulation layer (lx/emul, C, against the Linux headers) provides what they import and asks DerpOS for little
//! (`exports`). The first full driver is the network driver e1000 (`net`).

mod disk;
mod exports;
mod load;
pub mod net;
mod pages;
mod usbdk;

pub use disk::update as update_drivers;

/// `selftest`: the matching of device names.
pub fn selftest() -> bool {
    disk::selftest()
}
pub mod warn;

use crate::sync::{Mutex, MutexGuard};
use crate::task::IdentityMap;
use core::sync::atomic::{AtomicBool, Ordering};
use load::{Module, Symbols};

/// Held around every call into module code. Linux is built for one processor, so its atomics and locks do nothing
/// between processors: module code must never run twice at once.
static CODE: Mutex<()> = Mutex::new(());

/// The turn to call into module code, on the identity map: its code runs there, and its pointers are physical.
fn code() -> (IdentityMap, MutexGuard<'static, ()>) {
    let turn = CODE.lock();
    (IdentityMap::enter(), turn) // dropped in this order
}

static LOADED: AtomicBool = AtomicBool::new(false);

fn start() -> Result<i32, &'static str> {
    let mut symbols = Symbols::new();
    let emulation = Module::load(include_bytes!(concat!(env!("OUT_DIR"), "/emul.ko")), &mut symbols)?;
    let driver = Module::load(include_bytes!(concat!(env!("OUT_DIR"), "/probe.ko")), &mut symbols)?;
    let _code = code();
    // SAFETY: the module is part of the signed kernel image, and `init_module` takes nothing
    let result = unsafe { driver.run("init_module") }?;
    // a driver's code and data stay for good
    core::mem::forget((emulation, driver));
    Ok(result)
}

/// `lxmod`: loads the built-in test driver and runs it.
pub fn test() {
    if LOADED.swap(true, Ordering::SeqCst) {
        crate::println!("lxmod: already loaded");
        return;
    }
    match start() {
        Ok(result) => crate::println!("driver registered: {result}"),
        Err(e) => crate::println!("lxmod: {e}"),
    }
}
