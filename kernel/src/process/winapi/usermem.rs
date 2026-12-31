//! Reading and writing the program's memory.

use super::*;

/// LastErrorValue in the thread environment block.
const LAST_ERROR: u64 = 0x68;

impl Process {
    pub(super) fn read_byte(&mut self, address: u64) -> Result<u8, &'static str> {
        let seen = self.translate(address, false).ok_or("damaged PE file")?;
        Ok(unsafe { *(seen as *const u8) })
    }

    pub(super) fn read_word16(&mut self, address: u64) -> Result<u16, &'static str> {
        Ok(self.read_byte(address)? as u16 | (self.read_byte(address + 1)? as u16) << 8)
    }

    pub(super) fn read_dword(&mut self, address: u64) -> Result<u32, &'static str> {
        Ok(self.read_word16(address)? as u32 | (self.read_word16(address + 2)? as u32) << 16)
    }

    pub(super) fn read_qword(&mut self, address: u64) -> Result<u64, &'static str> {
        Ok(self.read_dword(address)? as u64 | (self.read_dword(address + 4)? as u64) << 32)
    }

    /// A write while the program runs: only into memory it has. `copy_in` maps what is missing, which is for the
    /// loader: here it would take a page of a range that counts as free.
    pub(in crate::process) fn copy_out(&mut self, address: u64, data: &[u8]) -> Result<(), &'static str> {
        if !self.accessible(address, data.len() as u64, true) {
            return Err("no such memory");
        }
        self.copy_in(address, data, true, false)
    }

    pub(super) fn write_qword(&mut self, address: u64, value: u64) -> Result<(), &'static str> {
        self.copy_in(address, &value.to_le_bytes(), true, false)
    }

    /// A NUL terminated UTF-16 string from user memory.
    pub(in crate::process) fn wide(&mut self, address: u64, limit: u64) -> Option<String> {
        self.wide_units(address, limit).filter(|text| text.1).map(|text| text.0)
    }

    /// Like `wide`, but a longer string is cut to fit `limit` units with its NUL.
    pub(in crate::process) fn wide_cut(&mut self, address: u64, limit: u64) -> Option<String> {
        self.wide_units(address, limit.saturating_sub(1)).map(|text| text.0)
    }

    /// At most `limit` units of a string, and whether its NUL came within them.
    fn wide_units(&mut self, address: u64, limit: u64) -> Option<(String, bool)> {
        let mut units = Vec::new();
        for i in 0..limit {
            let low = self.translate(address.checked_add(i * 2)?, false)?;
            let high = self.translate(address.checked_add(i * 2 + 1)?, false)?;
            let unit = unsafe { (low as *const u8).read() as u16 | ((high as *const u8).read() as u16) << 8 };
            if unit == 0 {
                return Some((String::from_utf16_lossy(&units), true));
            }
            units.push(unit);
        }
        Some((String::from_utf16_lossy(&units), false))
    }

    /// Writes `text` as UTF-16 with a NUL if it fits in `capacity` units. Returns the units written without the NUL,
    /// or, if it did not fit, the units needed with it.
    pub(in crate::process) fn put_wide(&mut self, address: u64, capacity: u64, text: &str) -> u64 {
        let units: Vec<u16> = text.encode_utf16().collect();
        let needed = units.len() as u64 + 1;
        if address == 0 || capacity < needed || !self.accessible(address, needed * 2, true) {
            return needed;
        }
        for (i, u) in units.iter().chain(core::iter::once(&0)).enumerate() {
            usercopy::write(address + i as u64 * 2, *u);
        }
        needed - 1
    }

    pub(super) fn windows_path(&mut self, address: u64) -> Option<String> {
        let path = self.path(address)?;
        Some(self.user_path(&path, true))
    }

    pub(in crate::process) fn store_dword(&mut self, address: u64, value: u32) {
        if address != 0 && self.accessible(address, 4, true) {
            usercopy::write(address, value);
        }
    }

    pub(in crate::process) fn store_qword(&mut self, address: u64, value: u64) {
        if address != 0 && self.accessible(address, 8, true) {
            usercopy::write(address, value);
        }
    }

    /// The fifth and later arguments lie on the stack, after the return address and the shadow space.
    pub(super) fn stack_argument(&mut self, rsp: u64, n: u64) -> u64 {
        let at = rsp.wrapping_add(0x28 + n * 8);
        if self.accessible(at, 8, false) { usercopy::read(at) } else { 0 }
    }

    /// Memory for the program's heap: a bump allocator over pages, nothing is reused.
    pub(super) fn heap_alloc(&mut self, size: u64) -> u64 {
        // the size comes from the program: more than it may ever have must not overflow the arithmetic
        if size > crate::limits::program_pages() as u64 * PAGE {
            return 0;
        }
        let need = size.max(1).div_ceil(16) * 16 + 16;
        if self.winx.heap_cur + need > self.winx.heap_end {
            let chunk = need.max(HEAP_CHUNK).div_ceil(PAGE) * PAGE;
            let start = self.mmap(0, chunk, 3, 0x22, u64::MAX, 0);
            if start < 0 {
                return 0;
            }
            (self.winx.heap_cur, self.winx.heap_end) = (start as u64, start as u64 + chunk);
        }
        let at = self.winx.heap_cur;
        self.winx.heap_cur += need;
        self.store_qword(at, size); // the size lies before the block
        at + 16
    }

    pub(in crate::process) fn peek32(&mut self, address: u64) -> u32 {
        if address != 0 && self.accessible(address, 4, false) { usercopy::read(address) } else { 0 }
    }

    pub(super) fn peek64(&mut self, address: u64) -> u64 {
        if address != 0 && self.accessible(address, 8, false) { usercopy::read(address) } else { 0 }
    }

    /// The error code of the calling thread (GetLastError): it lies in the thread environment block, as on Windows, so
    /// that threads do not see each other's errors.
    pub(super) fn last_error(&mut self) -> u32 {
        self.peek32(task::gs_base().wrapping_add(LAST_ERROR))
    }

    pub(in crate::process) fn set_error(&mut self, code: u32) {
        self.store_dword(task::gs_base().wrapping_add(LAST_ERROR), code);
    }

    /// Wide or narrow text of the given length (in units; -1: up to the NUL).
    pub(super) fn text_of(&mut self, address: u64, length: i32, wide: bool) -> Option<String> {
        if length < 0 {
            return if wide { self.wide(address, 1024) } else { self.path(address) };
        }
        let length = (length as u64).min(4096);
        let size = if wide { length * 2 } else { length };
        if !self.accessible(address, size, false) {
            return None;
        }
        Some(if wide {
            String::from_utf16_lossy(&usercopy::vec::<u16>(address, length as usize))
        } else {
            String::from_utf8_lossy(&usercopy::vec::<u8>(address, length as usize)).into_owned()
        })
    }
}
