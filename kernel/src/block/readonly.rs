//! The write lock of the `readonly` build, for trying DerpOS on a machine with real data: every disk is wrapped
//! before anything else sees it, so no file system, cache or tool can reach a driver's write.

use super::{BlockDevice, Result};
use alloc::sync::Arc;

struct ReadOnly(Arc<dyn BlockDevice>);

pub fn wrap(disk: Arc<dyn BlockDevice>) -> Arc<dyn BlockDevice> {
    Arc::new(ReadOnly(disk))
}

impl BlockDevice for ReadOnly {
    fn sector_size(&self) -> usize {
        self.0.sector_size()
    }

    fn sector_count(&self) -> u64 {
        self.0.sector_count()
    }

    fn read(&self, lba: u64, buf: &mut [u8]) -> Result<()> {
        self.0.read(lba, buf)
    }

    fn write(&self, _lba: u64, _buf: &[u8]) -> Result<()> {
        Err("this DerpOS build does not write to disks")
    }

    fn flush(&self) -> Result<()> {
        Ok(()) // nothing was written
    }
}
