//! What the DLL imports, its lock and its memory.

use core::sync::atomic::{AtomicU32, Ordering};

#[cfg_attr(target_arch = "x86", link(name = "kernel32", kind = "raw-dylib", import_name_type = "undecorated"))]
#[cfg_attr(not(target_arch = "x86"), link(name = "kernel32", kind = "raw-dylib"))]
unsafe extern "system" {
    pub fn ExitProcess(code: u32) -> !;
    pub fn Sleep(milliseconds: u32);
    pub fn CreateThread(
        security: usize,
        stack: usize,
        function: unsafe extern "system" fn(usize) -> u32,
        parameter: usize,
        flags: u32,
        id: *mut u32,
    ) -> usize;
    pub fn CloseHandle(handle: usize) -> i32;
    fn VirtualAlloc(address: usize, size: usize, kind: u32, protect: u32) -> *mut u8;
    fn VirtualFree(address: *mut u8, size: usize, kind: u32) -> i32;
    /// DerpOS's: opens the program's channel of the mixer (48000 Hz, 16 bit stereo); 0 without a sound card.
    pub fn DerpAudioOpen() -> u32;
    /// Queues up to `frames` frames; how many were taken.
    pub fn DerpAudioWrite(samples: *const i16, frames: u32) -> u32;
    /// Frames queued and not yet taken by the mixer.
    pub fn DerpAudioQueued() -> u32;
    /// Gives the channel back.
    pub fn DerpAudioClose() -> u32;
}

/// Zeroed memory of its own pages (the process heap never gives memory back); null if there is none.
pub fn alloc(size: usize) -> *mut u8 {
    // SAFETY: MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE: new memory
    unsafe { VirtualAlloc(0, size, 0x3000, 4) }
}

/// # Safety
/// `memory` came from `alloc` and nothing uses it any more.
pub unsafe fn free(memory: *mut u8) {
    // SAFETY: MEM_RELEASE of a whole allocation
    unsafe { VirtualFree(memory, 0, 0x8000) };
}

static LOCKED: AtomicU32 = AtomicU32::new(0);

/// The one lock of the DLL: around the list of buffers and what the mixer thread reads of them. No pointer of the
/// program is used while it is held, so that a bad one cannot leave it locked.
pub struct Guard;

pub fn lock() -> Guard {
    while LOCKED.compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed).is_err() {
        // SAFETY: plain call
        unsafe { Sleep(1) };
    }
    Guard
}

impl Drop for Guard {
    fn drop(&mut self) {
        LOCKED.store(0, Ordering::Release);
    }
}
