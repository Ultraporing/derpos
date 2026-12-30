//! `dsound.dll` of DerpOS: the part of DirectSound games use, for 64 and 32 bit programs (built by the kernel's
//! build.rs, served by the loader when the program has no `dsound.dll` of its own). Everything runs in the program:
//! the buffers are its memory, a thread of this DLL mixes the playing ones and hands the result to one channel of the
//! kernel's mixer (`DerpAudio*`, `winapi/derpaudio.rs`). Not there: 3D sound, effects, position notifications and
//! capture. What the program passes is checked for null and range; a wild pointer faults the program that passed it,
//! as on Windows.
#![no_std]
// the loops of memset and memcpy must not become calls of themselves
#![no_builtins]

mod buffer;
mod device;
mod format;
mod mem;
mod methods;
mod mix;
mod sys;

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    // SAFETY: ends the process; going on after a broken check is worse
    unsafe { sys::ExitProcess(255) }
}

pub const OK: u32 = 0;
pub const INVALIDPARAM: u32 = 0x8007_0057;
pub const OUTOFMEMORY: u32 = 0x8007_000E;
pub const NOINTERFACE: u32 = 0x8000_4002;
pub const UNSUPPORTED: u32 = 0x8000_4001;
pub const NOAGGREGATION: u32 = 0x8004_0110;
pub const BADFORMAT: u32 = 0x8878_0064;
pub const NODRIVER: u32 = 0x8878_0078;
pub const CONTROLUNAVAIL: u32 = 0x8878_001E;
pub const INVALIDCALL: u32 = 0x8878_0032;
pub const PRIOLEVELNEEDED: u32 = 0x8878_0046;
pub const ALREADYINITIALIZED: u32 = 0x8878_0082;

/// A GUID from its parts as written, as the number its 16 bytes read as.
pub const fn guid_of(first: u32, second: u16, third: u16, rest: u64) -> u128 {
    first as u128 | (second as u128) << 32 | (third as u128) << 48 | (rest.swap_bytes() as u128) << 64
}

pub const IID_UNKNOWN: u128 = guid_of(0, 0, 0, 0xC000_0000_0000_0046);

/// A GUID as one number (read without alignment).
///
/// # Safety
/// `guid` is null or points to 16 readable bytes.
pub unsafe fn guid(guid: *const u8) -> u128 {
    if guid.is_null() {
        return 0;
    }
    // SAFETY: the caller's promise
    unsafe { core::ptr::read_unaligned(guid as *const u128) }
}

/// Writes `value` through a pointer of the program; false if it is null.
///
/// # Safety
/// `to` is null or writable.
pub unsafe fn put<T>(to: *mut T, value: T) -> bool {
    if to.is_null() {
        return false;
    }
    // SAFETY: the caller's promise
    unsafe { to.write_unaligned(value) };
    true
}
