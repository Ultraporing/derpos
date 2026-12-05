//! Filesystem interface. Paths are absolute and normalized ("/", "/a/b"),
//! names are UTF-8.

use crate::block::Result;
use alloc::string::String;
use alloc::vec::Vec;

pub enum Kind {
    File,
    Directory,
    Symlink(String),
}

pub struct DirEntry {
    pub name: String,
    pub kind: Kind,
    pub size: u64,
}

pub trait FileSystem: Send {
    fn name(&self) -> &'static str;
    fn list(&mut self, path: &str) -> Result<Vec<DirEntry>>;
    fn read_file(&mut self, path: &str) -> Result<Vec<u8>>;
    fn write_file(&mut self, _path: &str, _data: &[u8]) -> Result<()> {
        Err("read-only filesystem")
    }
    fn mkdir(&mut self, _path: &str) -> Result<()> {
        Err("read-only filesystem")
    }
    fn remove(&mut self, _path: &str) -> Result<()> {
        Err("read-only filesystem")
    }
    /// Writes everything out. Called before unmounting.
    fn sync(&mut self) -> Result<()> {
        Ok(())
    }
}
