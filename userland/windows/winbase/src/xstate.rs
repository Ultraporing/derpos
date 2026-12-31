//! What a CONTEXT holds beyond its fixed part: the CONTEXT_EX behind it with the extended state (XSTATE: AVX,
//! AVX-512, tiles), which the kernel puts there for a fault, and the debug registers. The functions of Windows that
//! find the state, and what `RtlRestoreContext` loads before the general registers. For 64 and 32 bit programs.

use core::arch::asm;
#[cfg(target_arch = "x86")]
use core::arch::x86::__cpuid_count;
#[cfg(target_arch = "x86_64")]
use core::arch::x86_64::__cpuid_count;

#[cfg(target_arch = "x86_64")]
mod layout {
    pub const SIZE: usize = 0x4D0;
    pub const FLAGS: usize = 0x30;
    pub const ARCHITECTURE: u32 = 0x10_0000;
    /// The FXSAVE area: x87 registers, then the XMM registers and their length.
    pub const LEGACY: usize = 0x100;
    pub const XMM: u32 = 256;
}
#[cfg(target_arch = "x86")]
mod layout {
    pub const SIZE: usize = 0x2CC;
    pub const FLAGS: usize = 0;
    pub const ARCHITECTURE: u32 = 0x1_0000;
    pub const LEGACY: usize = 0xCC;
    pub const XMM: u32 = 128;
}
use layout::*;

const FLOATING_POINT: u32 = 0x8;
const DEBUG_REGISTERS: u32 = 0x10;
const XSTATE: u32 = 0x40;
/// The XSAVE header lies where the 512 bytes of FXSAVE of a whole image end.
const HEADER: usize = 512;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    /// DerpOS' own: the debug registers of a CONTEXT go into the calling thread.
    fn DerpSetDebugRegisters(context: *const u8) -> i32;
}

/// The components the system keeps for programs (XCR0); 0 without XSAVE.
fn enabled() -> u64 {
    let leaf = unsafe { __cpuid_count(1, 0) };
    if leaf.ecx >> 27 & 1 == 0 {
        return 0;
    }
    let (low, high): (u32, u32);
    // SAFETY: XGETBV of XCR0, which OSXSAVE says there is
    unsafe { asm!("xgetbv", in("ecx") 0, out("eax") low, out("edx") high, options(nomem, nostack)) }
    u64::from(high) << 32 | u64::from(low)
}

/// Where the component `number` lies behind the header of an XSTATE area, and its length.
fn component(number: u32) -> (usize, usize) {
    let leaf = unsafe { __cpuid_count(0xD, number) };
    ((leaf.ebx as usize).wrapping_sub(HEADER), leaf.eax as usize)
}

/// The XSTATE area of a CONTEXT (its header) and its length, if the CONTEXT has a CONTEXT_EX of this layout.
unsafe fn area(context: *const u8) -> Option<(*mut u8, usize)> {
    let extension = unsafe { context.add(SIZE) };
    let word = |i: usize| unsafe { extension.add(4 * i).cast::<u32>().read_unaligned() };
    let back = (SIZE as u32).wrapping_neg();
    let (offset, length) = (word(4) as usize, word(5) as usize);
    if word(0) != back || word(2) != back || word(3) != SIZE as u32 {
        return None;
    }
    let header = unsafe { extension.add(offset) }.cast_mut();
    let fits = (0x18..0x1000).contains(&offset) && (64..0x1_0000).contains(&length) && header as usize % 64 == 0;
    fits.then_some((header, length))
}

unsafe fn flags(context: *const u8) -> u32 {
    unsafe { context.add(FLAGS).cast::<u32>().read() }
}

/// Loads the extended registers of the CONTEXT: every component the system keeps and the area has room for; one the
/// header does not name becomes initial.
unsafe fn load_extended(context: *const u8) {
    let Some((header, length)) = (unsafe { area(context) }) else { return };
    let mut mask = enabled() & !3;
    for number in 2..63 {
        if mask >> number & 1 != 0 && component(number).0.saturating_add(component(number).1) > length {
            mask &= !(1 << number);
        }
    }
    if mask == 0 {
        return;
    }
    // XRSTOR reads MXCSR where FXSAVE has it, 488 bytes before the header: that lies inside the CONTEXT, so the word
    // there is set for the instruction and put back
    let image = unsafe { header.sub(HEADER) };
    let mxcsr = unsafe { image.add(24).cast::<u32>() };
    unsafe {
        let kept = mxcsr.read_unaligned();
        asm!("stmxcsr [{}]", in(reg) mxcsr, options(nostack));
        asm!("xrstor [{}]", in(reg) image, in("eax") mask as u32, in("edx") (mask >> 32) as u32, options(nostack));
        mxcsr.write_unaligned(kept);
    }
}

/// What `RtlRestoreContext` does first with a CONTEXT that says it has debug registers or extended state.
pub unsafe extern "system" fn restore_extra(context: *const u8) {
    let flags = unsafe { flags(context) };
    if flags & ARCHITECTURE == 0 {
        return;
    }
    if flags & DEBUG_REGISTERS != 0 {
        unsafe { DerpSetDebugRegisters(context) };
    }
    if flags & XSTATE != 0 {
        unsafe { load_extended(context) };
    }
}

/// GetXStateFeaturesMask(context, &mask): the features the CONTEXT holds.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn GetXStateFeaturesMask(context: *const u8, mask: *mut u64) -> i32 {
    let flags = unsafe { flags(context) };
    if flags & ARCHITECTURE == 0 {
        return 0;
    }
    let mut found = if flags & FLOATING_POINT != 0 { 3 } else { 0 };
    if flags & XSTATE != 0
        && let Some((header, _)) = unsafe { area(context) }
    {
        found |= unsafe { header.cast::<u64>().read() };
    }
    unsafe { mask.write(found) };
    1
}

/// SetXStateFeaturesMask(context, mask): the features `RtlRestoreContext` is to take from the CONTEXT.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn SetXStateFeaturesMask(context: *mut u8, mask: u64) -> i32 {
    let flags = unsafe { flags(context) };
    if flags & ARCHITECTURE == 0 {
        return 0;
    }
    let extended = mask & enabled() & !3;
    let found = if flags & XSTATE != 0 { unsafe { area(context) } } else { None };
    match found {
        Some((header, _)) => unsafe { header.cast::<u64>().write(extended) },
        None if extended != 0 => return 0,
        None => {}
    }
    if mask & 3 != 0 {
        unsafe { context.add(FLAGS).cast::<u32>().write(flags | FLOATING_POINT) };
    }
    1
}

/// LocateXStateFeature(context, feature, &length): where the registers of a feature lie, or null.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn LocateXStateFeature(context: *mut u8, feature: u32, length: *mut u32) -> *mut u8 {
    let flags = unsafe { flags(context) };
    let none = core::ptr::null_mut();
    let found = match feature {
        0 => Some((unsafe { context.add(LEGACY) }, 160)),
        1 => Some((unsafe { context.add(LEGACY + 160) }, XMM)),
        2..63 if flags & XSTATE != 0 && enabled() >> feature & 1 != 0 => {
            let (at, size) = component(feature);
            unsafe { area(context) }
                .filter(|&(_, room)| at.saturating_add(size) <= room)
                .map(|(header, _)| (unsafe { header.add(at) }, size as u32))
        }
        _ => None,
    };
    let Some((pointer, size)) = found.filter(|_| flags & ARCHITECTURE != 0) else { return none };
    if !length.is_null() {
        unsafe { length.write(size) };
    }
    pointer
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn SetLastError(error: u32);
}

const INVALID_PARAMETER: u32 = 87;
const INSUFFICIENT_BUFFER: u32 = 122;
/// The CONTEXT_EX: three pairs of offset and length.
const EXTENSION: usize = 24;

fn refuse(error: u32) -> i32 {
    // SAFETY: no pointers
    unsafe { SetLastError(error) };
    0
}

/// The bytes of an XSTATE area (header and components) for `mask`.
fn room(mask: u64) -> usize {
    let mask = mask & enabled();
    (2..63).filter(|&n| mask >> n & 1 != 0).map(|n| component(n).0 + component(n).1).fold(64, usize::max)
}

/// InitializeContext2(buffer, flags, &context, &length, mask): a CONTEXT in the program's buffer, with its CONTEXT_EX
/// and, for CONTEXT_XSTATE, room for the features of `mask`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn InitializeContext2(
    buffer: *mut u8,
    flags: u32,
    context: *mut *mut u8,
    length: *mut u32,
    mask: u64,
) -> i32 {
    if flags & ARCHITECTURE == 0 || length.is_null() {
        return refuse(INVALID_PARAMETER);
    }
    let area = if flags & XSTATE != 0 { room(mask) } else { 0 };
    let needed = SIZE + EXTENSION + 15 + if area != 0 { 63 + area } else { 0 };
    let given = unsafe { length.read() } as usize;
    unsafe { length.write(needed as u32) };
    if buffer.is_null() || context.is_null() || given < needed {
        return refuse(INSUFFICIENT_BUFFER);
    }
    unsafe { length.write(given as u32) };
    let start = unsafe { buffer.add(buffer.align_offset(16)) };
    let extension = unsafe { start.add(SIZE) };
    let behind = unsafe { extension.add(EXTENSION) };
    let header = if area != 0 { unsafe { behind.add(behind.align_offset(64)) } } else { behind };
    let offset = header as usize - extension as usize;
    let back = (SIZE as u32).wrapping_neg();
    let chunks = [back, (SIZE + offset + area) as u32, back, SIZE as u32, offset as u32, area as u32];
    for (i, value) in chunks.into_iter().enumerate() {
        unsafe { extension.add(4 * i).cast::<u32>().write_unaligned(value) };
    }
    // the header of the area: no feature yet, not compacted
    for i in 0..if area != 0 { 8 } else { 0 } {
        unsafe { header.cast::<u64>().add(i).write(0) };
    }
    unsafe {
        start.add(FLAGS).cast::<u32>().write(flags);
        context.write(start);
    }
    1
}

/// InitializeContext(buffer, flags, &context, &length): the same with room for every feature the system keeps.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn InitializeContext(
    buffer: *mut u8,
    flags: u32,
    context: *mut *mut u8,
    length: *mut u32,
) -> i32 {
    unsafe { InitializeContext2(buffer, flags, context, length, !0) }
}

/// The bytes of a CONTEXT that each flag stands for.
#[cfg(target_arch = "x86_64")]
const PARTS: &[(u32, usize, usize)] = &[
    (1, 0x38, 0x3A),
    (1, 0x42, 0x48),
    (1, 0x98, 0xA0),
    (1, 0xF8, 0x100),
    (2, 0x78, 0x98),
    (2, 0xA0, 0xF8),
    (4, 0x3A, 0x42),
    (FLOATING_POINT, 0x34, 0x38),
    (FLOATING_POINT, 0x100, 0x300),
    (DEBUG_REGISTERS, 0x48, 0x78),
];
#[cfg(target_arch = "x86")]
const PARTS: &[(u32, usize, usize)] = &[
    (1, 0xB4, 0xCC),
    (2, 0x9C, 0xB4),
    (4, 0x8C, 0x9C),
    (FLOATING_POINT, 0x1C, 0x8C),
    (DEBUG_REGISTERS, 0x04, 0x1C),
    (0x20, 0xCC, 0x2CC),
];

/// Byte by byte: this library has no `memmove` of its own to call.
unsafe fn copy(from: *const u8, to: *mut u8, length: usize) {
    for i in 0..length {
        unsafe { to.add(i).write_volatile(from.add(i).read()) };
    }
}

/// CopyContext(destination, flags, source): the parts that `flags` names and the source has.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn CopyContext(to: *mut u8, wanted: u32, from: *const u8) -> i32 {
    let (have, had) = unsafe { (flags(from), flags(to)) };
    if wanted & have & had & ARCHITECTURE == 0 {
        return refuse(INVALID_PARAMETER);
    }
    let parts = wanted & have & !ARCHITECTURE;
    for &(part, start, end) in PARTS {
        if parts & part != 0 {
            unsafe { copy(from.add(start), to.add(start), end - start) };
        }
    }
    if parts & XSTATE != 0 {
        let both = unsafe { (area(to), area(from)) };
        let (Some((into, space)), Some((source, length))) = both else { return refuse(INVALID_PARAMETER) };
        let mut mask = unsafe { source.cast::<u64>().read() };
        for number in 2..63 {
            if mask >> number & 1 == 0 {
                continue;
            }
            let (at, size) = component(number);
            if at.saturating_add(size) > space.min(length) {
                mask &= !(1 << number);
                continue;
            }
            unsafe { copy(source.add(at), into.add(at), size) };
        }
        unsafe { into.cast::<u64>().write(mask) };
    }
    unsafe { to.add(FLAGS).cast::<u32>().write(had | parts) };
    1
}
