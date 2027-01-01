//! A kernel without the Linux drivers has no /dev/dri: nothing of this is ever made.

pub struct File(core::convert::Infallible);

pub struct Mapping {
    pub pages: u64,
}

impl Mapping {
    pub fn pointer(&self) -> u64 {
        0
    }
}

/// What a driver's fault handler did.
#[derive(Clone, Copy)]
pub enum Faulted {
    There,
    Again,
    Nothing,
}

// no program has driver memory or an `mm_struct` here
pub fn fault(_mapping: u64, _index: u64) -> Faulted {
    Faulted::Nothing
}

pub fn holds_processor() -> bool {
    false
}

pub fn invalidate_start(_mm: u64, _start: u64, _end: u64) -> bool {
    false
}

pub fn invalidate_end(_mm: u64, _start: u64, _end: u64) {}

pub fn mm_gone(_mm: u64) {}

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
