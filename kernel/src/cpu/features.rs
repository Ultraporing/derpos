//! What DerpOS switches on so that programs can use the processor's instructions, on every CPU: the XSAVE state
//! components (XCR0, XFD), FSGSBASE, protection keys, the time stamp counter's processor number and the wait limit of
//! UMWAIT. Kernel safety: programs never write the kernel's GS base (it is swapped in only around two loads in
//! `entry.rs`, where only KERNEL_GS_BASE counts), and `usercopy` lifts PKRU while it copies.

use super::{rdmsr, wrmsr};
use crate::task::MAX_CPUS;
use core::arch::asm;
use core::arch::x86_64::{__cpuid, __cpuid_count, CpuidResult};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// XCR0 bits.
pub const PKRU: u64 = 1 << 9;
pub const TILE_CONFIG: u64 = 1 << 17;
pub const TILE_DATA: u64 = 1 << 18;
const APX: u64 = 1 << 19;
/// x87, SSE, AVX and the three AVX-512 parts: what kernel code may use inside `hw::simd`.
pub const KERNEL_VECTORS: u64 = 0xE7;
/// Components 2 to 19 have a size and an offset of their own.
const COMPONENTS: usize = 20;
/// PKRU as Linux starts a program: everything but key 0 is denied.
pub const INITIAL_PKRU: u32 = 0x5555_5554;

const IA32_XFD: u32 = 0x1C4;
const IA32_XFD_ERR: u32 = 0x1C5;
const IA32_UMWAIT_CONTROL: u32 = 0xE1;
const IA32_TSC_AUX: u32 = 0xC000_0103;
const IA32_EFER: u32 = 0xC000_0080;
const CR4_PCE: u64 = 1 << 8;
const CR4_FSGSBASE: u64 = 1 << 16;
const CR4_OSXSAVE: u64 = 1 << 18;
const CR4_PKE: u64 = 1 << 22;

static XSAVE_SIZE: AtomicU64 = AtomicU64::new(0);
static XSAVE_MASK: AtomicU64 = AtomicU64::new(0);
/// The components a thread gets only when it first uses them (XFD).
static DYNAMIC: AtomicU64 = AtomicU64::new(0);
/// Offset << 32 | size, in the standard format.
static LAYOUT: [AtomicU64; COMPONENTS] = [const { AtomicU64::new(0) }; COMPONENTS];
static FSGSBASE: AtomicBool = AtomicBool::new(false);
static KEYS: AtomicBool = AtomicBool::new(false);
/// What IA32_XFD of each CPU holds.
static XFD_NOW: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];

/// A CPUID leaf, zeros if the processor does not have it (Intel would answer with another one).
pub fn leaf(number: u32, sub: u32) -> CpuidResult {
    if number <= __cpuid(number & 0x8000_0000).eax {
        __cpuid_count(number, sub)
    } else {
        CpuidResult { eax: 0, ebx: 0, ecx: 0, edx: 0 }
    }
}

/// Bytes of an XSAVE area with every component (0: XSAVE is not used, FXSAVE is).
pub fn xsave_size() -> usize {
    XSAVE_SIZE.load(Ordering::Relaxed) as usize
}

pub fn xsave_mask() -> u64 {
    XSAVE_MASK.load(Ordering::Relaxed)
}

pub fn dynamic_mask() -> u64 {
    DYNAMIC.load(Ordering::Relaxed)
}

/// Offset and size of a state component in the standard format.
pub fn component(number: usize) -> (usize, usize) {
    let both = LAYOUT.get(number).map_or(0, |v| v.load(Ordering::Relaxed));
    ((both >> 32) as usize, both as u32 as usize)
}

/// Bytes of an area that holds the components of `mask`.
pub fn size_of_mask(mask: u64) -> usize {
    (2..COMPONENTS).filter(|&n| mask >> n & 1 != 0).map(|n| component(n).0 + component(n).1).fold(576, usize::max)
}

/// Do programs have RDFSBASE and its relatives?
pub fn fsgsbase() -> bool {
    FSGSBASE.load(Ordering::Relaxed)
}

/// Are protection keys on (RDPKRU, WRPKRU)?
pub fn protection_keys() -> bool {
    KEYS.load(Ordering::Relaxed)
}

pub fn rdpkru() -> u32 {
    let value: u32;
    // SAFETY: only called with CR4.PKE on (`protection_keys`)
    unsafe { asm!("rdpkru", in("ecx") 0, out("eax") value, out("edx") _, options(nostack, preserves_flags)) }
    value
}

/// Not `nomem`: no access to memory may move across it.
pub fn wrpkru(value: u32) {
    // SAFETY: only called with CR4.PKE on; PKRU restricts user pages only, which `usercopy` alone reaches
    unsafe { asm!("wrpkru", in("eax") value, in("ecx") 0, in("edx") 0, options(nostack, preserves_flags)) }
}

pub fn read_fs_base() -> u64 {
    if !fsgsbase() {
        return rdmsr(0xC000_0100);
    }
    let value: u64;
    // SAFETY: CR4.FSGSBASE is on
    unsafe { asm!("rdfsbase {}", out(reg) value, options(nomem, nostack, preserves_flags)) }
    value
}

pub fn read_gs_base() -> u64 {
    if !fsgsbase() {
        return rdmsr(0xC000_0101);
    }
    let value: u64;
    // SAFETY: CR4.FSGSBASE is on; this is the active base, the program's
    unsafe { asm!("rdgsbase {}", out(reg) value, options(nomem, nostack, preserves_flags)) }
    value
}

/// What IA32_XFD of CPU `cpu` holds from now on: the components that fault at their first use.
pub fn set_xfd(cpu: usize, value: u64) {
    if dynamic_mask() != 0 && XFD_NOW[cpu].swap(value, Ordering::Relaxed) != value {
        wrmsr(IA32_XFD, value);
    }
}

/// The value IA32_XFD of CPU `cpu` holds.
pub fn xfd_now(cpu: usize) -> u64 {
    XFD_NOW[cpu].load(Ordering::Relaxed)
}

/// IA32_XFD_ERR for a guest that runs next.
pub fn set_xfd_error(value: u64) {
    if dynamic_mask() != 0 {
        wrmsr(IA32_XFD_ERR, value);
    }
}

/// What a guest left in IA32_XFD_ERR, which is 0 afterwards; None without XFD.
pub fn take_xfd_error() -> Option<u64> {
    (dynamic_mask() != 0).then(|| take_xfd_fault())
}

/// Which component's first use raised the #NM just taken; clears the record.
pub fn take_xfd_fault() -> u64 {
    if dynamic_mask() == 0 {
        return 0;
    }
    let what = rdmsr(IA32_XFD_ERR);
    wrmsr(IA32_XFD_ERR, 0);
    what
}

fn update_cr4(set: u64, clear: u64) {
    // SAFETY: callers pass only bits that the CPU has (CPUID) or that may be cleared
    unsafe {
        let cr4: u64;
        asm!("mov {}, cr4", out(reg) cr4);
        asm!("mov cr4, {}", in(reg) (cr4 | set) & !clear);
    }
}

fn set_xcr0(mask: u64) {
    // SAFETY: CR4.OSXSAVE is on and the mask is a subset of what CPUID offers
    unsafe { asm!("xsetbv", in("ecx") 0, in("eax") mask as u32, in("edx") (mask >> 32) as u32) }
}

/// The components to switch on: what the processor offers of those DerpOS knows.
fn wanted() -> u64 {
    let offered = leaf(0xD, 0);
    let offered = u64::from(offered.eax) | u64::from(offered.edx) << 32;
    let keys = if leaf(7, 0).ecx >> 3 & 1 != 0 { PKRU } else { 0 };
    let mut mask = offered & (KERNEL_VECTORS | keys | TILE_CONFIG | TILE_DATA | APX);
    // AVX-512 and AMX come whole or not at all
    for group in [0xE0, TILE_CONFIG | TILE_DATA] {
        if mask & group != group {
            mask &= !group;
        }
    }
    mask
}

/// The vector and tile state of this CPU. The boot CPU fills in the sizes.
fn enable_state(boot: bool) {
    let (max, features) = (__cpuid(0).eax, __cpuid(1));
    if max < 0xD || features.ecx >> 26 & 1 == 0 {
        return; // old CPU: FXSAVE and SSE only
    }
    let mask = wanted();
    if mask & 3 != 3 {
        return;
    }
    update_cr4(CR4_OSXSAVE, 0);
    set_xcr0(mask);
    // XFD for the components that support it (CPUID 0xD: subleaf 1 EAX 4, the component's ECX 2)
    let xfd = leaf(0xD, 1).eax >> 4 & 1 != 0;
    let dynamic = if xfd && mask & TILE_DATA != 0 && leaf(0xD, 18).ecx >> 2 & 1 != 0 { TILE_DATA } else { 0 };
    if xfd {
        wrmsr(IA32_XFD, 0); // what the firmware left
    }
    if !boot {
        return;
    }
    for n in (2..COMPONENTS).filter(|&n| mask >> n & 1 != 0) {
        let part = leaf(0xD, n as u32);
        LAYOUT[n].store(u64::from(part.ebx) << 32 | u64::from(part.eax), Ordering::Relaxed);
    }
    XSAVE_SIZE.store(u64::from(leaf(0xD, 0).ebx).max(576), Ordering::Relaxed);
    XSAVE_MASK.store(mask, Ordering::Relaxed);
    DYNAMIC.store(dynamic, Ordering::Relaxed);
}

/// Switches everything on, on the calling CPU, which is number `cpu`.
pub fn enable(cpu: usize) {
    let (basic, extended, amd) = (leaf(7, 0), leaf(0x8000_0001, 0), leaf(0x8000_0008, 0));
    enable_state(cpu == 0);
    super::pmu::init(cpu);
    // RDPMC stays the kernel's (performance counters), whatever the firmware left
    update_cr4(0, CR4_PCE);
    if basic.ebx & 1 != 0 {
        update_cr4(CR4_FSGSBASE, 0);
        FSGSBASE.store(true, Ordering::Relaxed);
    }
    if basic.ecx >> 3 & 1 != 0 && xsave_mask() & PKRU != 0 {
        update_cr4(CR4_PKE, 0);
        KEYS.store(true, Ordering::Relaxed);
    }
    // RDTSCP and RDPID give the processor's number, as on Linux
    if extended.edx >> 27 & 1 != 0 || basic.ecx >> 22 & 1 != 0 {
        wrmsr(IA32_TSC_AUX, cpu as u64);
    }
    // UMWAIT and TPAUSE: at most 100000 ticks of the counter per wait, C0.2 allowed (Linux' values)
    if basic.ecx >> 5 & 1 != 0 {
        wrmsr(IA32_UMWAIT_CONTROL, 100_000);
    }
    if amd.ebx >> 8 & 1 != 0 {
        wrmsr(IA32_EFER, rdmsr(IA32_EFER) | 1 << 17); // MCOMMIT
    }
}
