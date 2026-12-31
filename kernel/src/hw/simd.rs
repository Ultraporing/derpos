//! The guard for kernel code that uses vector registers (XMM/YMM/ZMM).
//!
//! What the kernel does with vector state:
//! - The target (`x86_64-unknown-uefi`) is built with `-mmx,-sse,+soft-float`: compiled kernel code, interrupt stubs
//!   and handlers never touch XMM/YMM/ZMM, so the registers always hold the state of the user thread that runs (or ran
//!   last) on this CPU.
//! - `task::switch` saves and restores the vector state only for user threads (XSAVE/XRSTOR into the thread's area),
//!   not for kernel threads and not at interrupt entry.
//!
//! Hazards of kernel code that uses vector registers: it destroys the user's state (a user thread that is in a system
//! call would see changed registers), and a preemption inside the region would let `task::switch` save the kernel's
//! values as the user's state, or switch to another thread with the kernel's values still loaded. So `with_simd`
//! (1) turns interrupts off for the region (the timer cannot switch threads, no handler runs), (2) saves the complete
//! vector state with XSAVE (FXSAVE on old CPUs) into a buffer on the caller's stack (per call, so per CPU and per
//! thread: nothing is shared, SMP safe), (3) runs the code and (4) restores the state and the interrupt flag. NMIs
//! are not used by the kernel. Regions must be short: callers process at most `CHUNK` bytes per region.

use crate::cpu;
use core::arch::asm;
use core::mem::MaybeUninit;

/// Bytes a caller should process per region at most (interrupts stay off for about this much work).
pub const CHUNK: usize = 4096;

/// Largest XSAVE area the guard handles (x87, SSE, AVX, AVX-512 need 2688 bytes).
const AREA: usize = 4096;

#[repr(C, align(64))]
struct Area(MaybeUninit<[u8; AREA]>);

/// True when vector code may run inside `with_simd` on this CPU (the vector state is known and fits the buffer).
pub fn available() -> bool {
    cpu::xsave_mask() == 0 || cpu::features::size_of_mask(mask()) <= AREA
}

/// What kernel code may change: the vector registers, not the tiles or the protection keys.
fn mask() -> u64 {
    cpu::xsave_mask() & cpu::features::KERNEL_VECTORS
}

/// Runs `f`, which may use vector registers (through `#[target_feature]` functions), and gives the registers back
/// unchanged. Interrupts are off meanwhile: keep `f` short (see `CHUNK`). Panics when `available()` is false.
pub fn with_simd<R>(f: impl FnOnce() -> R) -> R {
    assert!(available(), "with_simd without usable vector state");
    let was_on = cpu::interrupts_enabled();
    cpu::cli();
    let mut area = Area(MaybeUninit::uninit());
    let base = area.0.as_mut_ptr() as *mut u8;
    let mask = mask();
    // SAFETY: `base` is 64-byte aligned and AREA >= the XSAVE area size (checked by `available`); the XSAVE header
    // (bytes 512..576) is cleared first because XSAVE writes only XSTATE_BV there and XRSTOR faults on stale reserved
    // bits. Interrupts are off, so nothing uses the vector registers between save and restore.
    unsafe {
        core::ptr::write_bytes(base.add(512), 0, 64);
        if mask != 0 {
            asm!("xsave64 [{}]", in(reg) base, in("eax") mask as u32, in("edx") (mask >> 32) as u32, options(nostack));
        } else {
            asm!("fxsave64 [{}]", in(reg) base, options(nostack));
        }
    }
    let result = f();
    // SAFETY: restores what was saved above from the same buffer.
    unsafe {
        if mask != 0 {
            asm!("xrstor64 [{}]", in(reg) base, in("eax") mask as u32, in("edx") (mask >> 32) as u32, options(nostack));
        } else {
            asm!("fxrstor64 [{}]", in(reg) base, options(nostack));
        }
    }
    if was_on {
        cpu::sti();
    }
    result
}

unsafe fn set_regs(a: u64, b: u64) {
    // SAFETY: only called with interrupts off or inside the guard, which restores the registers. The registers are not
    // declared as clobbered because the register class needs the `sse` target feature, which this target forbids.
    unsafe { asm!("movq xmm0, {a}", "movq xmm15, {b}", a = in(reg) a, b = in(reg) b, options(nomem, nostack)) }
}

unsafe fn get_regs() -> (u64, u64) {
    let (a, b): (u64, u64);
    // SAFETY: reads two registers, changes nothing.
    unsafe { asm!("movq {a}, xmm0", "movq {b}, xmm15", a = out(reg) a, b = out(reg) b, options(nomem, nostack)) }
    (a, b)
}

/// The guard gives XMM registers back unchanged, keeps interrupts off inside and restores the flag in both states.
pub fn selftest() -> bool {
    const A: (u64, u64) = (0x0123_4567_89AB_CDEF, 0xFEDC_BA98_7654_3210);
    let was_on = cpu::interrupts_enabled();
    cpu::cli(); // the registers set here must not be switched away during the test
    // SAFETY (all calls below): interrupts are off or inside the guard; the test touches only xmm0/xmm15 and puts
    // the old values back at the end.
    let (saved0, saved15) = unsafe { get_regs() };
    unsafe { set_regs(A.0, A.1) };
    let inner_off = with_simd(|| {
        unsafe { set_regs(!A.0, !A.1) };
        !cpu::interrupts_enabled()
    });
    let kept = unsafe { get_regs() } == A;
    let off_stays = !cpu::interrupts_enabled();
    cpu::sti();
    let on_inside_off = with_simd(|| !cpu::interrupts_enabled());
    let back_on = cpu::interrupts_enabled();
    cpu::cli();
    unsafe { set_regs(saved0, saved15) };
    if was_on {
        cpu::sti();
    }
    inner_off && kept && off_stays && on_inside_off && back_on
}
