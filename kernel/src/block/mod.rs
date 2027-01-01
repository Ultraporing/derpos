//! Block device interface. Drivers register devices here.

#[cfg(feature = "readonly")]
mod readonly;

use crate::sync::Lock;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

pub type Result<T> = core::result::Result<T, &'static str>;

/// One read of a batch (`read_many`): `buf.len()` is a multiple of the sector size; `result` is set per request.
pub struct Request<'a> {
    pub lba: u64,
    pub buf: &'a mut [u8],
    pub result: Result<()>,
}

impl<'a> Request<'a> {
    pub fn new(lba: u64, buf: &'a mut [u8]) -> Request<'a> {
        Request { lba, buf, result: Err("not read") }
    }
}

/// Runs a batch through `read`, one request after the other: the way of devices that cannot queue.
pub fn read_each(device: &(impl BlockDevice + ?Sized), requests: &mut [Request<'_>]) {
    for r in requests {
        r.result = device.read(r.lba, r.buf);
    }
}

/// The first error of a batch, if any.
pub fn first_error(requests: &[Request<'_>]) -> Result<()> {
    requests.iter().map(|r| r.result).find(|r| r.is_err()).unwrap_or(Ok(()))
}

pub trait BlockDevice: Send + Sync {
    /// Logical sector size in bytes (512 or 4096).
    fn sector_size(&self) -> usize;
    fn sector_count(&self) -> u64;
    /// `buf.len()` is a multiple of `sector_size()`.
    fn read(&self, lba: u64, buf: &mut [u8]) -> Result<()>;
    fn write(&self, lba: u64, buf: &[u8]) -> Result<()>;
    fn flush(&self) -> Result<()>;
    /// Several reads at once: a driver that can queue puts them all in flight before it waits, and each request
    /// gets its own result. The buffers stay borrowed until the call returns, and it returns only when every command
    /// is complete or its device was stopped, so no DMA can land in memory that was given back. Reads only: writes
    /// go one by one through `write` and are done before it returns, so a read never overtakes an earlier write.
    fn read_many(&self, requests: &mut [Request<'_>]) {
        read_each(self, requests);
    }
    /// Counts the times acknowledged writes may have been lost (a write or flush failed for good, or a flush met a
    /// reset): every volume of the drive fails its next flush after a change (`part::Volume::flush`).
    fn losses(&self) -> u64 {
        0
    }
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
    /// Counts the changes and removals of the medium of a removable drive (optical, floppy); `None` on a fixed
    /// disk. Whoever holds data of the old medium compares it with the number it saw.
    fn medium(&self) -> Option<u32> {
        None
    }
    /// Asks a removable drive whether its medium is still the same (does nothing while the drive is busy).
    fn poll_medium(&self) {}
    /// Unlocks and ejects the medium (SCSI START STOP UNIT).
    fn eject(&self) -> Result<()> {
        Err("this disk has no removable medium")
    }
}

static DEVICES: Lock<Vec<Arc<dyn BlockDevice>>> = Lock::new(Vec::new());

static GENERATION: AtomicU32 = AtomicU32::new(0);

/// Bytes read from and written to the disks since boot (behind the cache: what the devices really moved). One
/// relaxed add per request; the task manager turns them into a rate.
static READ_BYTES: AtomicU64 = AtomicU64::new(0);
static WRITTEN_BYTES: AtomicU64 = AtomicU64::new(0);

pub fn count_read(bytes: usize) {
    READ_BYTES.fetch_add(bytes as u64, Ordering::Relaxed);
}

pub fn count_written(bytes: usize) {
    WRITTEN_BYTES.fetch_add(bytes as u64, Ordering::Relaxed);
}

/// (bytes read, bytes written) since boot.
pub fn io_bytes() -> (u64, u64) {
    (READ_BYTES.load(Ordering::Relaxed), WRITTEN_BYTES.load(Ordering::Relaxed))
}

/// Changes whenever a disk appears or a removable one is pulled out: whoever shows the disks looks again.
pub fn generation() -> u32 {
    GENERATION.load(Ordering::Relaxed)
}

pub fn changed() {
    GENERATION.fetch_add(1, Ordering::Relaxed);
}

/// A device can report any size. Beyond this many sectors (no real drive comes near) sizes in bytes no longer fit, so
/// the answer is not believed: the drive counts as empty.
pub fn believable(sectors: u64) -> u64 {
    if sectors > 1 << 48 { 0 } else { sectors }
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

/// Looks at the removable drives about once a second (called wherever input is read); a changed medium shows up as
/// a new `medium()` number and a new `generation()`.
pub fn poll_media() {
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = crate::cpu::ticks();
    let last = LAST.load(Ordering::Relaxed);
    if now.wrapping_sub(last) < 100 || LAST.compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed).is_err() {
        return;
    }
    devices().iter().for_each(|d| d.poll_medium());
}

/// A view of a removable disk that fails once the medium it was made for is changed or gone: whatever was built
/// from the old medium (a mounted volume) can neither read nor write the new one by accident.
struct Guarded {
    device: Arc<dyn BlockDevice>,
    epoch: u32,
}

/// `device` itself if it is a fixed disk.
pub fn guard(device: Arc<dyn BlockDevice>) -> Arc<dyn BlockDevice> {
    match device.medium() {
        Some(epoch) => Arc::new(Guarded { device, epoch }),
        None => device,
    }
}

impl Guarded {
    fn check(&self) -> Result<()> {
        if self.device.medium() == Some(self.epoch) { Ok(()) } else { Err("the medium was changed or removed") }
    }
}

impl BlockDevice for Guarded {
    fn sector_size(&self) -> usize {
        self.device.sector_size()
    }
    fn sector_count(&self) -> u64 {
        self.device.sector_count()
    }
    fn read(&self, lba: u64, buf: &mut [u8]) -> Result<()> {
        self.check()?;
        self.device.read(lba, buf)
    }
    fn read_many(&self, requests: &mut [Request<'_>]) {
        match self.check() {
            Ok(()) => self.device.read_many(requests),
            Err(e) => requests.iter_mut().for_each(|r| r.result = Err(e)),
        }
    }
    fn write(&self, lba: u64, buf: &[u8]) -> Result<()> {
        self.check()?;
        self.device.write(lba, buf)
    }
    fn flush(&self) -> Result<()> {
        self.check()?;
        self.device.flush()
    }
    fn losses(&self) -> u64 {
        self.device.losses()
    }
    fn present(&self) -> bool {
        self.device.present()
    }
    fn medium(&self) -> Option<u32> {
        self.device.medium()
    }
}
