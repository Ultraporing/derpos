//! What the layer's graphics drivers ask about the machine (lx/derp.h): caching attributes, the FPU for the display
//! code, the memory, the processors, the card the firmware drew on and power.

use crate::cpu;
use crate::{mem, paging, phys, println, task};
use core::arch::asm;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

extern "sysv64" fn dk_set_caching(at: u64, size: u64, mode: u32) -> i32 {
    if mode <= 2 && paging::set_caching(at, size, mode.into()) { 0 } else { -1 }
}

extern "sysv64" fn dk_meminfo(total: *mut u64, free: *mut u64) {
    let (available, all) = mem::stats();
    // SAFETY: the layer passes places for both
    unsafe {
        total.write(all as u64);
        free.write(available as u64);
    }
}

extern "sysv64" fn dk_ram_end() -> u64 {
    mem::ram_end()
}

extern "sysv64" fn dk_cpus() -> u32 {
    task::cpu_count() as u32
}

/// The PCI function (by the layer's index) one of whose memory BARs holds the firmware's framebuffer, or -1.
/// The vendor of the card the firmware drew on.
pub(super) fn boot_vendor() -> Option<u16> {
    let index = u32::try_from(dk_boot_display()).ok()?;
    super::exports::vendor(index)
}

extern "sysv64" fn dk_boot_display() -> i32 {
    let pixels = crate::console::firmware_framebuffer();
    if pixels == 0 {
        return -1;
    }
    super::exports::holding(phys::virt_to_phys(pixels)).map_or(-1, |index| index as i32)
}

extern "sysv64" fn dk_power(restart: i32) {
    let why = if restart != 0 { crate::acpi::reset() } else { crate::acpi::power_off() };
    println!("drivers: {why}");
}

/// Room for x87, SSE, AVX and AVX-512 state.
const AREA: usize = 4096;

#[repr(C, align(64))]
struct Area(UnsafeCell<[u8; AREA]>);

// SAFETY: only the holder of the modules' processor uses it, between `dk_fpu_begin` and `dk_fpu_end`
unsafe impl Sync for Area {}

static SAVED: Area = Area(UnsafeCell::new([0; AREA]));
static DEPTH: AtomicU32 = AtomicU32::new(0);
static INTERRUPTS: AtomicBool = AtomicBool::new(false);

/// Is a driver's code using the FPU just now?
pub fn fpu_busy() -> bool {
    DEPTH.load(Ordering::Relaxed) != 0
}

/// What kernel code may change, as in `hw::simd`.
fn mask() -> u64 {
    cpu::xsave_mask() & cpu::features::KERNEL_VECTORS
}

/// Saves the thread's vector state (the kernel itself uses none), gives the driver a clean one and keeps interrupts off
/// until `dk_fpu_end`: a thread switch would not keep the driver's values.
extern "sysv64" fn dk_fpu_begin() {
    if DEPTH.fetch_add(1, Ordering::Relaxed) != 0 {
        return;
    }
    INTERRUPTS.store(cpu::interrupts_enabled(), Ordering::Relaxed);
    cpu::cli();
    let base = SAVED.0.get() as *mut u8;
    let mask = mask();
    assert!(mask == 0 || cpu::features::size_of_mask(mask) <= AREA, "vector state larger than expected");
    // SAFETY: the area is aligned, large enough (checked) and ours; MXCSR gets its reset value
    unsafe {
        core::ptr::write_bytes(base.add(512), 0, 64);
        if mask != 0 {
            asm!("xsave64 [{}]", in(reg) base, in("eax") mask as u32, in("edx") (mask >> 32) as u32, options(nostack));
        } else {
            asm!("fxsave64 [{}]", in(reg) base, options(nostack));
        }
        let mxcsr: u32 = 0x1F80;
        asm!("fninit", "ldmxcsr [{}]", in(reg) &mxcsr, options(nostack));
    }
}

extern "sysv64" fn dk_fpu_end() {
    let depth = DEPTH.load(Ordering::Relaxed);
    if depth == 0 {
        println!("drivers: kernel_fpu_end without a begin");
        return;
    }
    DEPTH.store(depth - 1, Ordering::Relaxed);
    if depth > 1 {
        return;
    }
    let base = SAVED.0.get() as *const u8;
    let mask = mask();
    // SAFETY: restores what `dk_fpu_begin` saved there
    unsafe {
        if mask != 0 {
            asm!("xrstor64 [{}]", in(reg) base, in("eax") mask as u32, in("edx") (mask >> 32) as u32, options(nostack));
        } else {
            asm!("fxrstor64 [{}]", in(reg) base, options(nostack));
        }
    }
    if INTERRUPTS.load(Ordering::Relaxed) {
        cpu::sti();
    }
}

pub fn address(name: &str) -> Option<u64> {
    Some(match name {
        "dk_set_caching" => dk_set_caching as *const () as u64,
        "dk_meminfo" => dk_meminfo as *const () as u64,
        "dk_ram_end" => dk_ram_end as *const () as u64,
        "dk_cpus" => dk_cpus as *const () as u64,
        "dk_boot_display" => dk_boot_display as *const () as u64,
        "dk_power" => dk_power as *const () as u64,
        "dk_fpu_begin" => dk_fpu_begin as *const () as u64,
        "dk_fpu_end" => dk_fpu_end as *const () as u64,
        _ => return None,
    })
}
