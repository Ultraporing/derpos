//! Guest memory as the host reaches it. The guest's processors and the host threads that serve them write it at any
//! time, so no Rust reference to it is ever made: bytes are only copied in and out through raw pointers. All of it is
//! hostile, and every access is checked. Uses nothing of the kernel, so `derptool` tests it.

use core::cell::UnsafeCell;
use core::marker::PhantomData;
use core::ptr::{self, NonNull};
use core::sync::atomic::{AtomicU8, Ordering};

#[derive(Clone, Copy)]
pub struct Mem<'a> {
    start: *mut u8,
    length: usize,
    memory: PhantomData<&'a UnsafeCell<u8>>,
}

impl<'a> Mem<'a> {
    /// No memory at all.
    pub const EMPTY: Mem<'static> = Mem { start: NonNull::dangling().as_ptr(), length: 0, memory: PhantomData };

    /// The bytes of a buffer the caller has to itself.
    #[allow(dead_code)] // the tests
    pub fn new(bytes: &'a mut [u8]) -> Mem<'a> {
        Mem { start: bytes.as_mut_ptr(), length: bytes.len(), memory: PhantomData }
    }

    /// # Safety
    /// `length` bytes at `start` stay allocated for `'a`, and nothing holds a reference to them meanwhile.
    pub unsafe fn raw(start: *mut u8, length: usize) -> Mem<'a> {
        Mem { start, length, memory: PhantomData }
    }

    pub fn len(self) -> usize {
        self.length
    }

    fn span(self, at: usize, length: usize) -> Option<*mut u8> {
        let inside = at.checked_add(length).is_some_and(|end| end <= self.length);
        // SAFETY: inside the block
        inside.then(|| unsafe { self.start.add(at) })
    }

    /// Fills `out` from `at`; false (and `out` as it was) if not all of it is there.
    pub fn read(self, at: usize, out: &mut [u8]) -> bool {
        let Some(from) = self.span(at, out.len()) else { return false };
        // SAFETY: the span lies in the block, `out` is the caller's own
        unsafe { ptr::copy(from, out.as_mut_ptr(), out.len()) }
        true
    }

    /// Sets `bits` of the byte at `at`, as one locked access: the guest's other processors may change it too.
    pub fn set_bits(self, at: usize, bits: u8) {
        if let Some(byte) = self.span(at, 1) {
            // SAFETY: one byte inside the block
            unsafe { AtomicU8::from_ptr(byte) }.fetch_or(bits, Ordering::SeqCst);
        }
    }

    /// Puts `bytes` at `at`; false (and nothing written) if not all of it is there.
    pub fn write(self, at: usize, bytes: &[u8]) -> bool {
        let Some(to) = self.span(at, bytes.len()) else { return false };
        // SAFETY: as above
        unsafe { ptr::copy(bytes.as_ptr(), to, bytes.len()) }
        true
    }
}
