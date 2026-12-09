//! Block device interface. Drivers register devices here.

#[cfg(feature = "readonly")]
mod readonly;

use crate::sync::Lock;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

pub type Result<T> = core::result::Result<T, &'static str>;

pub trait BlockDevice: Send + Sync {
    /// Logical sector size in bytes (512 or 4096).
    fn sector_size(&self) -> usize;
    fn sector_count(&self) -> u64;
    /// `buf.len()` is a multiple of `sector_size()`.
    fn read(&self, lba: u64, buf: &mut [u8]) -> Result<()>;
    fn write(&self, lba: u64, buf: &[u8]) -> Result<()>;
    fn flush(&self) -> Result<()>;
    /// False once a removable device (USB stick) was pulled out: every access fails at once, the entry stays so
    /// that the numbers of the other disks do not change.
    fn present(&self) -> bool {
        true
    }
    /// The one exception of the write lock (`readonly` builds): these sectors of this device may be written.
    fn allow_writes(&self, _first: u64, _count: u64) {}
    /// The device behind a cache, for measurements; `None` if this one is not cached.
    fn raw(&self) -> Option<Arc<dyn BlockDevice>> {
        None
    }
}

static DEVICES: Lock<Vec<Arc<dyn BlockDevice>>> = Lock::new(Vec::new());

static GENERATION: AtomicU32 = AtomicU32::new(0);

/// Changes whenever a disk appears or a removable one is pulled out: whoever shows the disks looks again.
pub fn generation() -> u32 {
    GENERATION.load(Ordering::Relaxed)
}

pub fn changed() {
    GENERATION.fetch_add(1, Ordering::Relaxed);
}

pub fn register(device: Arc<dyn BlockDevice>) {
    #[cfg(feature = "readonly")]
    let device = readonly::wrap(device);
    let device = crate::cache::wrap(device);
    DEVICES.lock().push(device);
    changed();
}

pub fn devices() -> Vec<Arc<dyn BlockDevice>> {
    DEVICES.lock().clone()
}
