//! The `FileSystem` trait implementation.

use super::*;
use crate::fs::Space;

impl FileSystem for Writer {
    fn case_sensitive(&self) -> bool {
        true
    }
    fn name(&self) -> &'static str {
        "ext4"
    }
    fn space(&mut self) -> Option<Space> {
        let sb = &self.superblock;
        let wide = |low: usize, high: usize| {
            let word = |at: usize| u32::from_le_bytes(sb[at..at + 4].try_into().unwrap()) as u64;
            word(low) | if word(0x60) & 0x80 != 0 { word(high) << 32 } else { 0 } // INCOMPAT_64BIT
        };
        let block = 1024u64 << u32::from_le_bytes(sb[0x18..0x1C].try_into().unwrap()).min(6);
        let total = wide(0x04, 0x150);
        Some(Space { block, total, free: wide(0x0C, 0x158).min(total) })
    }
    fn list(&mut self, path: &str) -> Result<Vec<DirEntry>> {
        self.ext.list(path)
    }
    fn read_file(&mut self, path: &str) -> Result<Vec<u8>> {
        self.ext.read_file(path)
    }
    fn write_file(&mut self, path: &str, data: &[u8]) -> Result<()> {
        self.change(|w, tx| w.plan_write(tx, path, data))
    }
    fn stat(&mut self, path: &str) -> Result<DirEntry> {
        self.ext.stat(path)
    }
    fn ranges(&self) -> bool {
        true
    }
    fn read_at(&mut self, path: &str, offset: u64, out: &mut [u8]) -> Result<usize> {
        self.ext.read_at(path, offset, out)
    }
    fn write_at(&mut self, path: &str, offset: u64, data: &[u8]) -> Result<()> {
        self.change(|w, tx| w.plan_write_at(tx, path, offset, data))
    }
    fn set_len(&mut self, path: &str, len: u64) -> Result<()> {
        self.change(|w, tx| w.plan_set_len(tx, path, len))
    }
    fn mkdir(&mut self, path: &str) -> Result<()> {
        self.change(|w, tx| w.plan_mkdir(tx, path))
    }
    fn remove(&mut self, path: &str) -> Result<()> {
        self.change(|w, tx| w.plan_remove(tx, path))
    }
    fn rename(&mut self, from: &str, to: &str) -> Result<bool> {
        self.change(|w, tx| w.plan_rename(tx, from, to)).map(|()| true)
    }
    fn sync(&mut self) -> Result<()> {
        self.ext.volume.flush()
    }
}
