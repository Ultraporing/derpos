//! The one instance of the emulation layer (`emul.ko`) that the drivers of the image and of the boot volume run on:
//! the network's and the GPU's.

use super::load::{Module, Symbols};
use super::threads::Layer;
use crate::sync::Mutex;

static EMULATION: Mutex<Option<(Layer, Symbols)>> = Mutex::new(None);

/// Loads the layer on the first call. The symbols are what it defines: each user loads its drivers against a copy.
pub fn get() -> Result<(Layer, Symbols), &'static str> {
    let mut slot = EMULATION.lock();
    if let Some((layer, symbols)) = slot.as_ref() {
        return Ok((*layer, symbols.clone()));
    }
    let mut symbols = Symbols::new();
    let emulation = Module::load(include_bytes!(concat!(env!("OUT_DIR"), "/emul.ko")), &mut symbols)?;
    let layer = Layer::of(&symbols)?;
    // the layer's code and data stay for good
    core::mem::forget(emulation);
    *slot = Some((layer, symbols.clone()));
    Ok((layer, symbols))
}
