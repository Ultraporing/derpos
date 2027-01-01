//! What the drivers ask of the kernel. The drivers themselves and what has no hardware behind it are the kernel's own
//! files; the block device, the partition and the clock are small stand-ins.

pub mod block {
    pub type Result<T> = core::result::Result<T, &'static str>;
}

pub mod part {
    use crate::block::Result;
    use crate::disk::Disk;
    use std::sync::{Arc, Mutex};

    /// A partition that is the whole disk.
    #[derive(Clone)]
    pub struct Volume {
        pub disk: Arc<Mutex<Disk>>,
        pub sectors: u64,
    }

    impl Volume {
        pub fn new(disk: Disk) -> Volume {
            let sectors = disk.sectors();
            Volume { disk: Arc::new(Mutex::new(disk)), sectors }
        }
        fn check(&self, lba: u64, len: usize) -> Result<()> {
            assert!(len % 512 == 0, "a driver asked for {len} bytes");
            if lba >= self.sectors || (len / 512) as u64 > self.sectors - lba {
                return Err("access past the end of the volume");
            }
            Ok(())
        }
        pub fn read(&self, lba: u64, buf: &mut [u8]) -> Result<()> {
            self.check(lba, buf.len())?;
            self.disk.lock().unwrap_or_else(|e| e.into_inner()).read(lba, buf)
        }
        pub fn write(&self, lba: u64, buf: &[u8]) -> Result<()> {
            self.check(lba, buf.len())?;
            self.disk.lock().unwrap_or_else(|e| e.into_inner()).write(lba, buf)
        }
        pub fn flush(&self) -> Result<()> {
            self.disk.lock().unwrap_or_else(|e| e.into_inner()).flush();
            Ok(())
        }
        pub fn writes(&self) -> u64 {
            self.disk.lock().unwrap_or_else(|e| e.into_inner()).writes
        }
    }
}

pub mod mem {
    pub fn file_limit() -> u64 {
        64 << 20
    }
    pub fn spare() -> usize {
        256 << 20
    }
    pub fn file_buffer(length: usize) -> Result<Vec<u8>, &'static str> {
        let mut buffer = Vec::new();
        if length as u64 > file_limit() || buffer.try_reserve_exact(length).is_err() {
            return Err("out of memory");
        }
        buffer.resize(length, 0);
        Ok(buffer)
    }
    pub fn copy(bytes: &[u8]) -> Result<Vec<u8>, &'static str> {
        let mut buffer = file_buffer(bytes.len())?;
        buffer.copy_from_slice(bytes);
        Ok(buffer)
    }
}

pub mod clock {
    pub fn unix_time() -> u64 {
        1_800_000_000
    }
}

/// What `hw/simd.rs` asks of the kernel's `cpu` module (as in fuzz/src/lib.rs).
pub mod cpu {
    pub fn xsave_mask() -> u64 {
        0
    }
    pub fn xsave_size() -> usize {
        0
    }
    pub fn interrupts_enabled() -> bool {
        false
    }
    pub fn cli() {}
    pub fn sti() {}
    pub mod features {
        pub const KERNEL_VECTORS: u64 = 0xE7;
        pub fn size_of_mask(_mask: u64) -> usize {
            0
        }
    }
}

/// Only the self test of `fs.rs` (not run here) asks for this.
pub mod files {
    pub mod route {
        pub fn names_match(_fold: bool, _a: &str, _b: &str) -> u8 {
            0
        }
    }
}
