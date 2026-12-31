//! Structures of the common controls in the calling program's layout: pointers in them, texts cut to the program's
//! room, and the `NMHDR` (`NMLISTVIEW`) a `WM_NOTIFY` points to (gui/native_notify.rs).

use super::*;
use crate::gui::native_notify::Notify;

/// Structures kept for the program at once: a message is dispatched long before as many more were taken.
const SLOTS: u64 = 32;
const SLOT: u64 = 64;

/// Where the notify structures of a program lie.
#[derive(Default)]
pub struct Ring {
    base: u64,
    next: u64,
}

impl Process {
    /// A pointer inside one of the program's structures as the kernel's address; 0 and -1 (a callback) stay.
    pub(super) fn field_pointer(&mut self, address: u64) -> u64 {
        if self.win32.is_none() {
            return self.peek64(address);
        }
        match self.peek32(address) {
            0 => 0,
            u32::MAX => u64::MAX,
            value => BASE + u64::from(value),
        }
    }

    /// Writes `text` with its NUL into `capacity` units, cut if it has to be; the units written without the NUL.
    pub(super) fn put_cut(&mut self, address: u64, capacity: u64, text: &str) -> u64 {
        let capacity = capacity.min(4096);
        if address == 0 || address == u64::MAX || capacity == 0 {
            return 0;
        }
        let mut units: Vec<u16> = text.encode_utf16().take(capacity as usize - 1).collect();
        units.push(0);
        let bytes: Vec<u8> = units.iter().flat_map(|u| u.to_le_bytes()).collect();
        match self.copy_out(address, &bytes) {
            Ok(()) => units.len() as u64 - 1,
            Err(_) => 0,
        }
    }

    /// Writes the structure of `notify` and gives the program's address of it, 0 without memory.
    pub(super) fn put_notify(&mut self, notify: &Notify) -> u64 {
        if self.winx.notify.base == 0 {
            self.winx.notify.base = self.heap_alloc(SLOTS * SLOT);
        }
        if self.winx.notify.base == 0 {
            return 0;
        }
        let at = self.winx.notify.base + self.winx.notify.next % SLOTS * SLOT;
        self.winx.notify.next = self.winx.notify.next.wrapping_add(1);
        let narrow = self.win32.is_some();
        let mut data = [0u8; SLOT as usize];
        let mut put = |offset: usize, value: u64, size: usize| {
            data[offset..offset + size].copy_from_slice(&value.to_le_bytes()[..size]);
        };
        // NMHDR: sender, id and code; NMLISTVIEW goes on with item, column, states, what changed, point and number
        let word = if narrow { 4 } else { 8 };
        put(0, notify.from, word);
        put(word, notify.id, word);
        put(2 * word, notify.code as u32 as u64, 4);
        let rest = if narrow { 12 } else { 24 };
        let numbers = [notify.item, notify.subitem, notify.new_state as i32, notify.old_state as i32];
        let numbers = numbers.into_iter().chain([notify.changed as i32, notify.point.0, notify.point.1]);
        for (n, value) in numbers.enumerate() {
            put(rest + n * 4, value as u32 as u64, 4);
        }
        put(if narrow { 40 } else { 56 }, notify.param, word);
        if self.copy_out(at, &data).is_err() {
            return 0;
        }
        if narrow { at - BASE } else { at }
    }
}
