//! Inserting into and cutting out of a file through the positional API (`stat`, `read_at`, `write_at`, `set_len`),
//! in blocks, so the file is never held in memory as a whole. Not atomic: a crash in the middle leaves the file
//! half moved. Also the number arguments of `write -o`, `cut` and `poke`, with clear messages.

use super::{Files, word};
use alloc::format;
use alloc::string::String;
use alloc::vec;

const BLOCK: usize = 64 * 1024;

/// Errors with numbers in them are text, so these functions use `String`.
pub type Res<T> = core::result::Result<T, String>;

/// A byte count or offset: digits only. Negative, not a number and too large are told apart.
pub fn parse_number(text: &str, what: &str) -> Res<u64> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("{what} is not a number: {text}"));
    }
    if text.starts_with('-') {
        return Err(format!("{what} must not be negative: {text}"));
    }
    text.parse().map_err(|_| format!("{what} too large: {text}"))
}

/// The next word as a number. A missing or bad one is reported (with `usage` when it is missing) and gives `None`.
pub(super) fn number_arg(args: &mut &str, what: &str, usage: &str) -> Option<u64> {
    let text = word(args);
    if text.is_empty() {
        crate::println!("{usage}");
        return None;
    }
    match parse_number(text, what) {
        Ok(n) => Some(n),
        Err(e) => {
            crate::println!("{e}");
            None
        }
    }
}

impl Files {
    /// Size of a file (a folder is an error).
    fn file_size(&mut self, path: &str) -> Res<u64> {
        let entry = self.stat(path)?;
        if matches!(entry.kind, crate::fs::Kind::Directory) {
            return Err(String::from("this is a folder"));
        }
        Ok(entry.size)
    }

    /// Reads exactly `buf.len()` bytes at `offset`.
    fn read_full(&mut self, path: &str, offset: u64, buf: &mut [u8]) -> Res<()> {
        let mut done = 0;
        while done < buf.len() {
            let at = offset.checked_add(done as u64).ok_or("file too large")?;
            match self.read_at(path, at, &mut buf[done..])? {
                0 => return Err(String::from("the file ended while it was moved")),
                n => done += n,
            }
        }
        Ok(())
    }

    /// Writes `data` at `offset`; `insert` pushes the rest of the file back, otherwise the bytes are replaced
    /// (behind the end the gap is filled with zeros). Nothing is changed when the offset is refused.
    pub(super) fn write_range(&mut self, path: &str, offset: u64, data: &[u8], insert: bool) -> Res<()> {
        let size = match self.file_size(path) {
            Ok(size) => size,
            Err(_) if offset == 0 => return Ok(self.write(path, data)?), // not there yet: create it
            Err(e) => return Err(e),
        };
        if insert && offset > size {
            return Err(format!("offset {offset} is past the end of the file (size {size})"));
        }
        offset.checked_add(data.len() as u64).and_then(|end| end.checked_add(size)).ok_or("offset too large")?;
        if insert && !data.is_empty() {
            let new_size = size + data.len() as u64;
            self.set_len(path, new_size)?;
            // the tail moves back to front, so nothing is overwritten before it was copied
            let mut buf = vec![0u8; BLOCK];
            let mut end = size;
            while end > offset {
                let n = ((end - offset).min(BLOCK as u64)) as usize;
                let from = end - n as u64;
                self.read_full(path, from, &mut buf[..n])?;
                self.write_at(path, from + data.len() as u64, &buf[..n])?;
                end = from;
            }
        }
        Ok(self.write_at(path, offset, data)?)
    }

    /// The shell command `cut <file> <offset> <length>`.
    pub(super) fn cut_command(&mut self, mut args: &str) {
        let path = self.absolute(word(&mut args));
        let usage = "usage: cut <file> <offset> <length>";
        if let (Some(offset), Some(length)) =
            (number_arg(&mut args, "offset", usage), number_arg(&mut args, "length", usage))
        {
            match self.cut_range(&path, offset, length) {
                Ok(0) => crate::println!("cut: nothing to remove (length 0 or at the end)"),
                Ok(n) => crate::println!("cut {n} bytes at {offset}"),
                Err(e) => crate::println!("cut: {e}"),
            }
        }
    }

    /// Removes the range and closes the gap; gives the number of bytes removed.
    pub(super) fn cut_range(&mut self, path: &str, offset: u64, length: u64) -> Res<u64> {
        let size = self.file_size(path)?;
        if offset > size {
            return Err(format!("offset {offset} is past the end of the file (size {size})"));
        }
        let length = length.min(size - offset);
        if length == 0 {
            return Ok(0);
        }
        // the tail moves front to back
        let mut buf = vec![0u8; BLOCK];
        let mut from = offset + length;
        while from < size {
            let n = ((size - from).min(BLOCK as u64)) as usize;
            self.read_full(path, from, &mut buf[..n])?;
            self.write_at(path, from - length, &buf[..n])?;
            from += n as u64;
        }
        self.set_len(path, size - length)?;
        Ok(length)
    }
}
