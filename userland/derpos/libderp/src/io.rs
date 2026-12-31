//! The terminal: `print!`, `println!`, `eprintln!` and reading lines.

use crate::alloc::string::String;
use crate::sys::{self, Result, number};
use core::fmt::Write;

/// An open file descriptor as a text sink.
struct Out(u64);

impl Write for Out {
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        write_all(self.0, text.as_bytes()).map_err(|_| core::fmt::Error)
    }
}

pub(crate) fn write_all(descriptor: u64, mut data: &[u8]) -> Result<()> {
    while !data.is_empty() {
        let request = [descriptor, data.as_ptr() as u64, data.len() as u64, 0, 0, 0];
        let n = sys::check(number::WRITE, request)? as usize;
        if n == 0 {
            return Err(sys::Error(5));
        }
        data = &data[n.min(data.len())..];
    }
    Ok(())
}

pub(crate) fn read(descriptor: u64, buffer: &mut [u8]) -> Result<usize> {
    let request = [descriptor, buffer.as_mut_ptr() as u64, buffer.len() as u64, 0, 0, 0];
    sys::check(number::READ, request).map(|n| n as usize)
}

#[doc(hidden)]
pub fn print(descriptor: u64, text: core::fmt::Arguments) {
    // there is nowhere to report that the terminal cannot be written
    let _ = Out(descriptor).write_fmt(text);
}

/// The next line typed, without its end; `None` at the end of the input.
pub fn read_line() -> Option<String> {
    let mut line = crate::alloc::vec::Vec::new();
    let mut byte = [0u8];
    loop {
        match read(0, &mut byte) {
            Ok(1) if byte[0] == b'\n' => break,
            Ok(1) => line.push(byte[0]),
            _ if line.is_empty() => return None,
            _ => break,
        }
    }
    Some(String::from_utf8_lossy(&line).into_owned())
}

#[macro_export]
macro_rules! print {
    ($($arg:tt)*) => { $crate::io::print(1, format_args!($($arg)*)) };
}

#[macro_export]
macro_rules! println {
    () => { $crate::print!("\n") };
    ($($arg:tt)*) => { $crate::print!("{}\n", format_args!($($arg)*)) };
}

/// Like `println!`, to the error output.
#[macro_export]
macro_rules! eprintln {
    ($($arg:tt)*) => { $crate::io::print(2, format_args!("{}\n", format_args!($($arg)*))) };
}
