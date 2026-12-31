//! DerpOS Native ABI: the mark of a DerpOS program and the call with which its tests report results
//! (docs/sdk.md). A native program is a static x86-64 ELF with a note `DerpOS`, type 1, whose value is the
//! ABI version. Everything else of the ABI is the system call core of this module.

use super::*;

const ENOSPC: i64 = -28;

/// The newest ABI version this kernel runs.
pub const ABI: u32 = 1;
/// `report(name, length, passed)`: a system call number no other system uses.
pub(super) const REPORT: u64 = 0x4452_0001;
/// The longest name of a test and the most results one run keeps.
const NAME_MAX: usize = 48;
const CHECKS_MAX: usize = 256;

/// One result a test program reported.
pub struct Check {
    pub name: String,
    pub passed: bool,
}

/// What one run of a test program reported.
#[derive(Default)]
pub struct Results {
    pub checks: Vec<Check>,
    /// Results that came after the first `CHECKS_MAX` and were not kept.
    pub dropped: usize,
}

/// The ABI version the file is marked with, `None` if it is no 64-bit ELF with a DerpOS mark. The file is
/// untrusted: every offset is checked and the work is bounded.
pub fn mark(file: &[u8]) -> Option<u32> {
    fn number(bytes: &[u8], at: usize, length: usize) -> Option<u64> {
        let field = bytes.get(at..at.checked_add(length)?)?;
        Some(field.iter().rev().fold(0, |value, &b| value << 8 | b as u64))
    }
    if !file.starts_with(b"\x7fELF\x02\x01") {
        return None;
    }
    let (headers, size, count) = (number(file, 32, 8)?, number(file, 54, 2)?, number(file, 56, 2)?);
    for i in 0..count.min(64) {
        let at = usize::try_from(headers.checked_add(i * size)?).ok()?;
        if number(file, at, 4)? != 4 {
            continue; // not PT_NOTE
        }
        let start = usize::try_from(number(file, at.checked_add(8)?, 8)?).ok()?;
        let length = number(file, at.checked_add(32)?, 8)?.min(4096) as usize;
        let mut notes = file.get(start..start.checked_add(length)?)?;
        while notes.len() >= 12 {
            let (name, value, kind) = (number(notes, 0, 4)?, number(notes, 4, 4)?, number(notes, 8, 4)?);
            if name > 4096 || value > 4096 {
                break;
            }
            let (name, value) = (name as usize, value as usize);
            let at_value = 12 + name.next_multiple_of(4);
            if kind == 1 && notes.get(12..12 + name) == Some(b"DerpOS\0") && value >= 4 {
                return number(notes, at_value, 4).map(|v| v as u32);
            }
            notes = notes.get(at_value + value.next_multiple_of(4)..).unwrap_or(&[]);
        }
    }
    None
}

/// Whether this kernel can run a program marked with `abi`.
pub fn accept(abi: u32) -> Result<(), &'static str> {
    match abi {
        0 => Err("damaged DerpOS mark (ABI version 0)"),
        1..=ABI => Ok(()),
        _ => Err("this program needs a newer DerpOS: its native ABI is newer than this one's (1); update DerpOS \
                  or build it with the SDK of this version"),
    }
}

/// A test name as it may appear in a report: ASCII letters, digits, `_`, `-` and `.`, all else becomes `_`.
pub fn report_name(name: &[u8]) -> String {
    let safe = |&b: &u8| if b.is_ascii_alphanumeric() || b"_-.".contains(&b) { b as char } else { '_' };
    name.iter().take(NAME_MAX).map(safe).collect()
}

impl Process {
    /// The `REPORT` call: only programs with the DerpOS mark have it.
    pub(super) fn report_check(&mut self, address: u64, length: u64, passed: u64) -> i64 {
        if !self.native {
            return ENOSYS;
        }
        if length > NAME_MAX as u64 || !self.accessible(address, length, false) {
            return EINVAL;
        }
        let mut name = [0u8; NAME_MAX];
        let name = &mut name[..length as usize];
        usercopy::read_slice(address, name);
        let mut results = self.shared.results.lock();
        if results.checks.len() >= CHECKS_MAX {
            results.dropped = results.dropped.saturating_add(1);
            return ENOSPC;
        }
        results.checks.push(Check { name: report_name(name), passed: passed != 0 });
        0
    }
}
