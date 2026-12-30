//! The structures of user32 that have pointers or handles in them, in the layout of the calling program: 64 bit, or
//! the narrower one of a 32 bit program (`win32`). Addresses passed in are the kernel's; the program's memory is read
//! and written through the checked accesses only.

use super::*;

/// What `RegisterClass` needs of a `WNDCLASS(EX)`.
pub(super) struct ClassFields {
    /// The window procedure as the program knows it.
    pub wndproc: u64,
    /// A brush handle or a system color plus one.
    pub background: u64,
    /// The kernel's address of the class name.
    pub name: u64,
}

/// What the program is told about a new window (`CREATESTRUCT`); `name` and `class` are the kernel's addresses, or an
/// atom.
pub(super) struct CreateStruct {
    pub parameter: u64,
    pub height: i32,
    pub width: i32,
    pub style: u32,
    pub name: u64,
    pub class: u64,
}

/// A `MSG` without the pointer's place.
pub(super) struct Message {
    pub hwnd: u64,
    pub message: u32,
    pub wparam: u64,
    pub lparam: u64,
}

impl Process {
    /// `extended`: a `WNDCLASSEX`; the 32 bit `WNDCLASS` without the size field lies 4 bytes lower.
    pub(super) fn class_fields(&mut self, address: u64, extended: bool) -> ClassFields {
        if self.win32.is_none() {
            return ClassFields {
                wndproc: self.peek64(address.wrapping_add(8)),
                background: self.peek64(address.wrapping_add(48)),
                name: self.peek64(address.wrapping_add(64)),
            };
        }
        let at = if extended { address } else { address.wrapping_sub(4) };
        let [wndproc, background, name] = [8, 32, 40].map(|o| self.peek32(at.wrapping_add(o)) as u64);
        ClassFields { wndproc, background, name: if name < 0x1_0000 { name } else { BASE + name } }
    }

    /// The structure on the program's heap, as the program's address; 0 without memory.
    pub(super) fn put_create(&mut self, c: CreateStruct) -> u64 {
        let narrow = self.win32.is_some();
        let at = self.heap_alloc(if narrow { 48 } else { 80 });
        if at == 0 {
            return 0;
        }
        let mut data = [0u8; 80];
        let mut put = |offset: usize, value: u64, size: usize| {
            data[offset..offset + size].copy_from_slice(&value.to_le_bytes()[..size]);
        };
        if narrow {
            // the upper half of a kernel address is the window the program lies in: what is left is its address
            for (offset, value) in [(0, c.parameter), (16, c.height as u64), (20, c.width as u64), (32, c.style as u64)]
            {
                put(offset, value, 4);
            }
            put(36, c.name, 4);
            put(40, c.class, 4);
        } else {
            put(0, c.parameter, 8);
            put(32, c.height as u64, 4);
            put(36, c.width as u64, 4);
            put(48, c.style as u64, 4);
            put(56, c.name, 8);
            put(64, c.class, 8);
        }
        let _ = self.copy_out(at, &data[..if narrow { 48 } else { 80 }]);
        if narrow { at - BASE } else { at }
    }

    /// False if the program has no room for the `MSG` there.
    pub(super) fn put_message(&mut self, address: u64, m: &Message, time: u32) -> bool {
        let mut data = [0u8; 48];
        let size = if self.win32.is_some() {
            let words = [m.hwnd as u32, m.message, m.wparam as u32, m.lparam as u32, time, 0, 0];
            for (i, word) in words.iter().enumerate() {
                data[i * 4..i * 4 + 4].copy_from_slice(&word.to_le_bytes());
            }
            28
        } else {
            data[0..8].copy_from_slice(&m.hwnd.to_le_bytes());
            data[8..12].copy_from_slice(&m.message.to_le_bytes());
            data[16..24].copy_from_slice(&m.wparam.to_le_bytes());
            data[24..32].copy_from_slice(&m.lparam.to_le_bytes());
            data[32..36].copy_from_slice(&time.to_le_bytes());
            48
        };
        self.copy_out(address, &data[..size]).is_ok()
    }

    pub(super) fn read_message(&mut self, address: u64) -> Message {
        if self.win32.is_some() {
            let [hwnd, message, wparam, lparam] = [0, 4, 8, 12].map(|o| self.peek32(address.wrapping_add(o)));
            return Message { hwnd: hwnd as u64, message, wparam: wparam as u64, lparam: lparam as u64 };
        }
        Message {
            hwnd: self.peek64(address),
            message: self.peek32(address.wrapping_add(8)),
            wparam: self.peek64(address.wrapping_add(16)),
            lparam: self.peek64(address.wrapping_add(24)),
        }
    }

    /// The `PAINTSTRUCT` of `BeginPaint`: the context, whether the program is to erase, and the whole client area.
    pub(super) fn put_paint(&mut self, address: u64, dc: u64, erase: bool, (width, height): (i32, i32)) {
        let mut data = [0u8; 72];
        // the context is as wide as a pointer: what follows it starts 4 bytes lower for a 32 bit program
        let (handle, size) = if self.win32.is_some() { (4, 64) } else { (8, 72) };
        data[..handle].copy_from_slice(&dc.to_le_bytes()[..handle]);
        let mut put = |offset: usize, value: i32| data[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        put(handle, erase.into());
        put(handle + 12, width);
        put(handle + 16, height);
        let _ = self.copy_out(address, &data[..size]);
    }
}
