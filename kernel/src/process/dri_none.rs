//! A kernel without the Linux drivers has no /dev/dri: nothing of this is ever made.

use alloc::vec::Vec;

pub struct File(core::convert::Infallible);

pub struct Mapping {
    pub frames: Vec<u64>,
}

impl File {
    pub fn open(_minor: u32) -> Result<File, i64> {
        Err(-19)
    }

    pub fn ioctl(&self, _command: u32, _argument: u64) -> i64 {
        match self.0 {}
    }

    pub fn read(&self, _address: u64, _length: u64) -> i64 {
        match self.0 {}
    }

    pub fn poll(&self) -> u32 {
        match self.0 {}
    }

    pub fn seek(&self, _offset: i64, _whence: u32) -> i64 {
        match self.0 {}
    }

    pub fn mmap(&self, _pages: u64, _page: u64, _writable: bool) -> Result<Mapping, i64> {
        match self.0 {}
    }
}

pub fn restore() {}

pub fn screen_changing() {}

pub fn screen_lost() {}

pub fn changing() -> bool {
    false
}

pub fn drain() {}
