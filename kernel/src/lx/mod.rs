//! Linux drivers as modules (#39): the modules are built by Linux's own build system and loaded unchanged. The
//! emulation layer (lx/emul, C, against the Linux headers) provides what they import and asks DerpOS for little
//! (`exports`). The first full driver is the network driver e1000 (`net`).

mod disk;
pub mod dri;
mod emulation;
mod exports;
mod firmware;
pub mod gpu;
mod hw;
mod load;
pub mod net;
pub mod nv;
mod pages;
mod threads;
mod usbdk;

pub use disk::{devices, update as update_drivers};
pub use threads::released;

/// `selftest`: the matching of device names.
pub fn selftest() -> bool {
    disk::selftest()
}
pub mod warn;

use core::sync::atomic::{AtomicBool, Ordering};
use load::{Module, Symbols};
use threads::Layer;

static LOADED: AtomicBool = AtomicBool::new(false);

fn start() -> Result<i32, &'static str> {
    let mut symbols = Symbols::new();
    let emulation = Module::load(include_bytes!(concat!(env!("OUT_DIR"), "/emul.ko")), &mut symbols)?;
    let driver = Module::load(include_bytes!(concat!(env!("OUT_DIR"), "/probe.ko")), &mut symbols)?;
    let _code = Layer::of(&symbols)?.code();
    // SAFETY: the module is part of the signed kernel image, and `init_module` takes nothing
    let result = unsafe { driver.run("init_module") }?;
    // a driver's code and data stay for good
    core::mem::forget((emulation, driver));
    Ok(result)
}

/// `lxmod gpu`: loads amdgpu and all it needs without a card for it to take, and runs the layer's GPU self test.
pub fn test_gpu() {
    match gpu::load_only(gpu::Set::Amd) {
        Ok(()) => crate::println!("lxmod: amdgpu is loaded"),
        Err(e) => crate::println!("lxmod: {e}"),
    }
}

/// `lxmod intel`: the same with i915 and xe.
pub fn test_intel() {
    match gpu::load_only(gpu::Set::Intel) {
        Ok(()) => crate::println!("lxmod: i915 and xe are loaded"),
        Err(e) => crate::println!("lxmod: {e}"),
    }
}

/// `lxmod nvidia`: NVIDIA's open modules (`derptool lxbuild nvidia`) and the layer's test for them; with `card`, on
/// the card in the machine.
pub fn test_nvidia(card: bool) {
    match gpu::load_nvidia(card) {
        Ok(()) => crate::println!("lxmod: nvidia is loaded"),
        Err(e) => crate::println!("lxmod: {e}"),
    }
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
