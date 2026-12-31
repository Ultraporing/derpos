//! Files and folders. Paths are those of the DerpOS shell; relative ones start in its current folder. A written file
//! is stored when it is closed (dropped) or when the program ends through `main` returning, `exit` or a panic. A
//! program that faults or is stopped (Ctrl+C, `kill`) loses what it had not closed.

use crate::alloc::vec::Vec;
use crate::io::{read, write_all};
use crate::sys::{self, Result, number};

/// The longest path.
const PATH_MAX: usize = 512;

/// The path with the zero byte the kernel wants.
fn c_path(path: &str) -> Result<Vec<u8>> {
    if path.len() >= PATH_MAX || path.contains('\0') {
        return Err(sys::Error(22));
    }
    let mut bytes = Vec::from(path.as_bytes());
    bytes.push(0);
    Ok(bytes)
}

pub struct File(u64);

impl File {
    fn open_with(path: &str, flags: u64) -> Result<File> {
        let path = c_path(path)?;
        sys::check(number::OPEN, [path.as_ptr() as u64, flags, 0o644, 0, 0, 0]).map(File)
    }

    /// For reading.
    pub fn open(path: &str) -> Result<File> {
        File::open_with(path, 0)
    }

    /// A new or emptied file, for reading and writing.
    pub fn create(path: &str) -> Result<File> {
        File::open_with(path, 0o1102) // O_RDWR | O_CREAT | O_TRUNC
    }

    /// The number of bytes read, 0 at the end.
    pub fn read(&mut self, buffer: &mut [u8]) -> Result<usize> {
        read(self.0, buffer)
    }

    pub fn write_all(&mut self, data: &[u8]) -> Result<()> {
        write_all(self.0, data)
    }

    /// Moves to the byte `position` from the start.
    pub fn seek(&mut self, position: u64) -> Result<()> {
        sys::check(number::LSEEK, [self.0, position, 0, 0, 0, 0]).map(|_| ())
    }

    /// Closes and says whether the file could be stored.
    pub fn close(self) -> Result<()> {
        let descriptor = self.0;
        core::mem::forget(self);
        sys::check(number::CLOSE, [descriptor, 0, 0, 0, 0, 0]).map(|_| ())
    }
}

impl Drop for File {
    fn drop(&mut self) {
        sys::call(number::CLOSE, [self.0, 0, 0, 0, 0, 0]);
    }
}

/// The whole content of a file.
pub fn read_all(path: &str) -> Result<Vec<u8>> {
    let mut file = File::open(path)?;
    let mut data = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        match file.read(&mut chunk)? {
            0 => return Ok(data),
            n => data.extend_from_slice(&chunk[..n]),
        }
    }
}

/// Creates or replaces a file.
pub fn write(path: &str, data: &[u8]) -> Result<()> {
    let mut file = File::create(path)?;
    file.write_all(data)?;
    file.close()
}

pub fn remove(path: &str) -> Result<()> {
    let path = c_path(path)?;
    sys::check(number::UNLINK, [path.as_ptr() as u64, 0, 0, 0, 0, 0]).map(|_| ())
}

pub fn create_dir(path: &str) -> Result<()> {
    let path = c_path(path)?;
    sys::check(number::MKDIR, [path.as_ptr() as u64, 0o755, 0, 0, 0, 0]).map(|_| ())
}

pub fn rename(from: &str, to: &str) -> Result<()> {
    let (from, to) = (c_path(from)?, c_path(to)?);
    sys::check(number::RENAME, [from.as_ptr() as u64, to.as_ptr() as u64, 0, 0, 0, 0]).map(|_| ())
}
