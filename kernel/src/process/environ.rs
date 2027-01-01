//! The arguments and the environment of a program, and the stack that grows as a Linux program uses it.

use super::*;

/// What a program gets that another program did not start.
pub(super) const DEFAULT_ENV: [&str; 8] = [
    "PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
    "HOME=/root",
    "USER=root",
    "SHELL=/bin/sh",
    "TERM=linux",
    "LANG=C.UTF-8",
    // where the desktop's Wayland server is (wayland/)
    "XDG_RUNTIME_DIR=/run/user/0",
    "WAYLAND_DISPLAY=wayland-0",
];
/// The most strings of argv and of envp, the most bytes of one, and of all of them together.
pub(super) const STRINGS: usize = 256;
pub(super) const STRING: usize = 4096;
const TOTAL: usize = 64 * 1024;
/// How far below its top the stack of a 64-bit Linux program may grow (`ulimit -s` of 8 MiB).
pub(super) const STACK_MAX: u64 = 8 << 20;

impl Process {
    /// The NUL terminated strings that an array of pointers at `array` names, as execve takes argv and envp.
    pub(super) fn strings(&mut self, array: u64) -> Result<Vec<Vec<u8>>, i64> {
        const E2BIG: i64 = -7;
        let mut strings = Vec::new();
        let mut total = 0;
        // a 32 bit program's array holds 32 bit addresses, which are moved to where the kernel sees them
        let width = if self.compat_root != 0 { 4 } else { 8 };
        for i in 0..=STRINGS as u64 {
            let at = array.checked_add(i * width).ok_or(EFAULT)?;
            if array == 0 {
                break; // no array: no strings
            }
            if !self.accessible(at, width, false) {
                return Err(EFAULT);
            }
            let pointer = match width {
                4 => match usercopy::read::<u32>(at) {
                    0 => 0,
                    user => BASE + user as u64,
                },
                _ => usercopy::read(at),
            };
            if pointer == 0 {
                break;
            }
            let text = self.string(pointer)?;
            total += text.len() + 1;
            if total > TOTAL || strings.len() == STRINGS {
                return Err(E2BIG);
            }
            strings.push(text);
        }
        Ok(strings)
    }

    fn string(&mut self, address: u64) -> Result<Vec<u8>, i64> {
        let mut bytes = Vec::new();
        for i in 0..STRING as u64 {
            let byte_at = address.checked_add(i).and_then(|at| self.translate(at, false)).ok_or(EFAULT)?;
            // SAFETY: translate gave the address of a byte the program may read
            match unsafe { *(byte_at as *const u8) } {
                0 => return Ok(bytes),
                b => bytes.push(b),
            }
        }
        Err(-7)
    }

    /// Maps the page of `address` if it lies where the stack of this program may still grow; true if it did.
    pub(super) fn grow_stack(&mut self, address: u64) -> bool {
        let region = STACK_TOP - STACK_MAX..STACK_TOP - STACK_SIZE;
        // `map_limit` says that this program was given the room (a 64-bit Linux program)
        self.map_limit < region.start
            && region.contains(&address)
            && self.mapped(address & !(PAGE - 1)).is_none()
            && self.map(address & !(PAGE - 1), true, false).is_ok()
    }
}

/// The interpreter and its one option of a script's `#!` line. The file is untrusted, but it can only name a program
/// that the script's caller could start anyway.
pub(super) fn script_line(file: &[u8]) -> Option<(String, Option<String>)> {
    let head = &file[..file.len().min(256)];
    let line = head.strip_prefix(b"#!")?.split(|&b| b == b'\n').next()?;
    let line = core::str::from_utf8(line).ok()?.trim();
    let (program, option) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    let option = option.trim();
    program.starts_with('/').then(|| (String::from(program), (!option.is_empty()).then(|| String::from(option))))
}
