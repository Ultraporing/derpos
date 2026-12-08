//! Linux drivers as modules (#39): the modules are built by Linux's own build system and loaded unchanged. The
//! emulation layer (lx/emul, C, against the Linux headers) provides what they import and asks DerpOS for little
//! (`exports`). So far: PCI devices, register mapping and printk.

mod exports;
mod load;

use core::sync::atomic::{AtomicBool, Ordering};
use load::{Module, Symbols};

static LOADED: AtomicBool = AtomicBool::new(false);

fn start() -> Result<i32, &'static str> {
    let mut symbols = Symbols::new();
    let emulation = Module::load(include_bytes!(concat!(env!("OUT_DIR"), "/emul.ko")), &mut symbols)?;
    let driver = Module::load(include_bytes!(concat!(env!("OUT_DIR"), "/probe.ko")), &mut symbols)?;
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
