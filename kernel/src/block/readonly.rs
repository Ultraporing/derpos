//! The write lock of the `readonly` build, for trying DerpOS on a machine with real data: every disk is wrapped
//! before anything else sees it, so no file system, cache or tool can reach a driver's write.

use super::{BlockDevice, Result};
use crate::sync::Lock;
use alloc::sync::Arc;
use core::sync::atomic::{AtomicBool, Ordering};

/// Only one range is ever opened, whatever asks later.
static GRANTED: AtomicBool = AtomicBool::new(false);

struct ReadOnly {
    disk: Arc<dyn BlockDevice>,
    open: Lock<(u64, u64)>, // first sector and the one after the last
}

pub fn wrap(disk: Arc<dyn BlockDevice>) -> Arc<dyn BlockDevice> {
    Arc::new(ReadOnly { disk, open: Lock::new((0, 0)) })
}

impl BlockDevice for ReadOnly {
    fn sector_size(&self) -> usize {
        self.disk.sector_size()
    }

    fn sector_count(&self) -> u64 {
        self.disk.sector_count()
    }

    fn read(&self, lba: u64, buf: &mut [u8]) -> Result<()> {
        self.disk.read(lba, buf)
    }

    fn read_many(&self, requests: &mut [super::Request<'_>]) {
        self.disk.read_many(requests);
    }

    fn write(&self, lba: u64, buf: &[u8]) -> Result<()> {
        let (first, end) = *self.open.lock();
        let sectors = (buf.len() / self.disk.sector_size()) as u64;
        if lba >= first && lba.checked_add(sectors).is_some_and(|last| last <= end) {
            return self.disk.write(lba, buf);
        }
        Err("this DerpOS build does not write to disks")
    }

    fn allow_writes(&self, first: u64, count: u64) {
        if !GRANTED.swap(true, Ordering::SeqCst) {
            *self.open.lock() = (first, first.saturating_add(count));
        }
    }

    fn flush(&self) -> Result<()> {
        self.disk.flush()
    }
    fn losses(&self) -> u64 {
        self.disk.losses()
    }
    fn present(&self) -> bool {
        self.disk.present()
    }
    fn medium(&self) -> Option<u32> {
        self.disk.medium()
    }
    fn poll_medium(&self) {
        self.disk.poll_medium();
    }
    fn eject(&self) -> Result<()> {
        self.disk.eject()
    }
}
