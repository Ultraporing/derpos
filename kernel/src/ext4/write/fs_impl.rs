//! The `FileSystem` trait implementation.

use super::*;

impl FileSystem for Writer {
    fn case_sensitive(&self) -> bool {
        true
    }
    fn name(&self) -> &'static str {
        "ext4"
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
    fn sync(&mut self) -> Result<()> {
        self.ext.volume.flush()
    }
}
