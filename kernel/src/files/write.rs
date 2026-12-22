//! The shell command `write [-a] [-x] <file> <data>`: no newline is added, so any bytes can be written.

use super::range::number_arg;
use super::{Files, word};
use crate::block::Result;
use crate::println;
use alloc::string::ToString;
use alloc::vec::Vec;

const USAGE: &str = "usage: write [-a] [-x] [-f] [-o <offset> [-i]] <file> <data>  (-a append, -x hex digits, -o overwrite at, -i insert, -f a boot file)";

fn hex_value(c: u8) -> Option<u8> {
    (c as char).to_digit(16).map(|d| d as u8)
}

/// Hex digits in pairs; white space between them is ignored.
pub fn parse_hex(text: &str) -> Result<Vec<u8>> {
    let digits: Vec<u8> = text.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if digits.len() % 2 != 0 {
        return Err("-x: odd number of hex digits");
    }
    let mut out = Vec::with_capacity(digits.len() / 2);
    for pair in digits.chunks(2) {
        match (hex_value(pair[0]), hex_value(pair[1])) {
            (Some(high), Some(low)) => out.push(high << 4 | low),
            _ => return Err("-x: not a hex digit (use 0-9 and a-f)"),
        }
    }
    Ok(out)
}

/// Text with the escapes `\n`, `\r`, `\t`, `\\` and `\xHH`; any other backslash stays as it is.
pub fn unescape(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            let simple = match bytes[i + 1] {
                b'n' => Some(b'\n'),
                b'r' => Some(b'\r'),
                b't' => Some(b'\t'),
                b'\\' => Some(b'\\'),
                _ => None,
            };
            if let Some(byte) = simple {
                out.push(byte);
                i += 2;
                continue;
            }
            if bytes[i + 1] == b'x' && i + 3 < bytes.len() {
                if let (Some(high), Some(low)) = (hex_value(bytes[i + 2]), hex_value(bytes[i + 3])) {
                    out.push(high << 4 | low);
                    i += 4;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

impl Files {
    /// `args` is everything after the command name.
    pub(super) fn write_command(&mut self, mut args: &str) -> Result<()> {
        let (mut append, mut hex, mut insert, mut offset) = (false, false, false, None);
        loop {
            let before = args;
            match word(&mut args) {
                "-a" => append = true,
                "-x" => hex = true,
                "-i" => insert = true,
                "-ax" | "-xa" => (append, hex) = (true, true),
                "-f" => self.force = true, // a boot file of the boot volume may be changed (guard.rs)
                "-o" => match number_arg(&mut args, "offset", USAGE) {
                    Some(n) => offset = Some(n),
                    None => return Ok(()),
                },
                _ => {
                    args = before;
                    break;
                }
            }
        }
        if append && offset.is_some() {
            return Err("-a and -o cannot be used together");
        }
        if insert && offset.is_none() {
            return Err("-i needs -o <offset>");
        }
        let name = word(&mut args).to_string();
        if name.is_empty() {
            println!("{USAGE}");
            return Ok(());
        }
        // the data is the rest of the line as typed
        let data = if hex { parse_hex(args)? } else { unescape(args) };
        if let Some(offset) = offset {
            let spot = self.spot(&name)?;
            self.guard(&spot, false)?;
            if let Err(e) = self.write_range(&name, offset, &data, insert) {
                println!("write: {e}");
            }
            return Ok(());
        }
        if !append {
            return self.write(&name, &data);
        }
        let spot = self.changing(&name)?;
        let found = self.fs_on(&spot)?.stat(&spot.path);
        match found {
            Ok(entry) => self.fs_on(&spot)?.write_at(&spot.path, entry.size, &data),
            Err(_) => self.fs_on(&spot)?.write_file(&spot.path, &data), // not there yet: create it
        }
    }
}
