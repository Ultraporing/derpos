//! The pointer sized numbers of the program's structures: 32 bit programs have 4 bytes where 64 bit ones have 8.
//! What has a layout of its own in the two (overlapped I/O, completion ports, Winsock) goes through these.

use super::*;

impl Process {
    /// Is it a 32 bit program, whose pointers and handles have 4 bytes?
    pub(super) fn narrow(&self) -> bool {
        self.win32.is_some()
    }

    pub(super) fn ptr_size(&self) -> u64 {
        if self.narrow() { 4 } else { 8 }
    }

    /// A pointer sized number of the program (a `SOCKET`, a `size_t`).
    pub(super) fn value_at(&mut self, address: u64) -> u64 {
        if self.narrow() { u64::from(self.peek32(address)) } else { self.peek64(address) }
    }

    /// A pointer a structure of the program holds, as the kernel sees it (0 stays 0).
    pub(super) fn pointer_at(&mut self, address: u64) -> u64 {
        match self.value_at(address) {
            0 => 0,
            value if self.narrow() => BASE + value,
            value => value,
        }
    }

    /// A pointer as the program knows it.
    pub(super) fn program_pointer(&self, pointer: u64) -> u64 {
        if pointer != 0 && self.narrow() { pointer.wrapping_sub(BASE) } else { pointer }
    }

    /// Stores a pointer sized number; false if the program cannot be written there.
    pub(super) fn put_value(&mut self, address: u64, value: u64) -> bool {
        let bytes = value.to_le_bytes();
        let size = self.ptr_size() as usize;
        self.copy_out(address, &bytes[..size]).is_ok()
    }

    /// The address of an event handle as the program passes it.
    pub(super) fn event_address(&self, value: u64) -> u64 {
        if self.narrow() && value != 0 { BASE + (value & 0xFFFF_FFFF) } else { value }
    }
}
