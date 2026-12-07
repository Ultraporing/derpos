//! Typed passwords: a fixed buffer on the heap (it never grows, so no old copies are left behind by a
//! reallocation) that is overwritten when it is dropped. A password is never printed, logged or stored.

use alloc::boxed::Box;

/// The longest password in bytes.
pub const MAX: usize = 128;

pub struct Secret {
    bytes: [u8; MAX],
    len: usize,
}

impl Secret {
    pub fn new() -> Box<Secret> {
        Box::new(Secret { bytes: [0; MAX], len: 0 })
    }

    /// Adds a character; false if it does not fit.
    pub fn push(&mut self, c: char) -> bool {
        let mut utf8 = [0u8; 4];
        let encoded = c.encode_utf8(&mut utf8).as_bytes();
        let Some(end) = self.len.checked_add(encoded.len()).filter(|&end| end <= MAX) else { return false };
        self.bytes[self.len..end].copy_from_slice(encoded);
        self.len = end;
        wipe(&mut utf8);
        true
    }

    /// Removes the last character.
    pub fn pop(&mut self) {
        while self.len > 0 {
            self.len -= 1;
            let lead = self.bytes[self.len] & 0xC0 != 0x80;
            self.bytes[self.len] = 0;
            if lead {
                break;
            }
        }
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.len]
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn char_count(&self) -> usize {
        core::str::from_utf8(self.as_bytes()).map_or(self.len, |s| s.chars().count())
    }

    /// Same content? Does not stop at the first difference.
    pub fn same_as(&self, other: &Secret) -> bool {
        super::hash::equal(self.as_bytes(), other.as_bytes())
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        wipe(&mut self.bytes);
        self.len = 0;
    }
}

/// Overwrites `bytes` with zeros in a way the compiler may not leave out (it cannot know the memory is dead).
/// The one `unsafe` block of the module: a volatile write through a valid `&mut u8`.
pub fn wipe(bytes: &mut [u8]) {
    for byte in bytes.iter_mut() {
        // SAFETY: `byte` is a valid, aligned, exclusive reference.
        unsafe { core::ptr::write_volatile(byte, 0) };
    }
    core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
}
