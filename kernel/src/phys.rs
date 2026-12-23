//! The boundary between physical addresses (what page tables, devices and firmware tables speak) and the pointers
//! the kernel uses for them. All RAM and device memory is reached through the physical map in the upper half
//! (paging.rs: the same tables as the identity map, without execution), so no code may take one number for the other.
//!
//! The heap, and with it every stack, is in the physical map; the kernel image has a window of its own
//! (`higher.rs`). The identity map stays for the firmware's runtime services and the Linux modules: a pointer into
//! it is the physical address, which `virt_to_phys` also accepts.

use crate::higher::WINDOW;
use core::sync::atomic::{AtomicU64, Ordering};

/// Where the physical map starts: the first address of the upper half (PML4 slot 256).
pub const BASE: u64 = 0xFFFF_8000_0000_0000;
/// How much it can hold: PML4 slots 256..510; then come the kernel image (`higher`) and `paging::alias`.
pub const SPAN: u64 = 254 << 39;

/// 0 until the kernel's own tables are active: the firmware's have no physical map.
static OFFSET: AtomicU64 = AtomicU64::new(0);

/// The physical map exists now. For `paging::init`, once, before other CPUs run.
pub fn enable() {
    OFFSET.store(BASE, Ordering::Release);
}

/// Where the kernel reads and writes the physical address `phys`.
pub fn phys_to_virt(phys: u64) -> u64 {
    OFFSET.load(Ordering::Relaxed) + phys
}

/// `phys_to_virt` as a pointer.
pub fn ptr<T>(phys: u64) -> *mut T {
    phys_to_virt(phys) as *mut T
}

/// The physical address of a kernel pointer: into the physical map, the image window or the identity map. Not for
/// programs' addresses (their pages are translated by the process) nor for `paging::alias` addresses.
pub fn virt_to_phys(virt: u64) -> u64 {
    if (BASE..BASE + SPAN).contains(&virt) {
        virt - BASE
    } else if (WINDOW..WINDOW + (1 << 39)).contains(&virt) {
        virt - WINDOW
    } else {
        virt
    }
}

/// `virt_to_phys` of a pointer.
pub fn of<T: ?Sized>(pointer: *const T) -> u64 {
    virt_to_phys(pointer as *const u8 as u64)
}

/// For the `hardening` command: the map is there, and reads there what the identity map reads.
pub fn check() -> bool {
    static PROBE: AtomicU64 = AtomicU64::new(0x4465_7270_5068_7973);
    let at = of(&PROBE as *const AtomicU64);
    OFFSET.load(Ordering::Relaxed) == BASE
        // SAFETY: a static of the kernel, seen through the other mapping
        && unsafe { ptr::<u64>(at).read_volatile() } == PROBE.load(Ordering::Relaxed)
}

/// For the `security` command: the image, the heap and the running stack are in the upper half.
pub fn kernel_is_high() -> bool {
    static IN_IMAGE: u8 = 0;
    let (heap, stack) = (alloc::boxed::Box::new(0u8), 0u8);
    let high = |at: *const u8| at as u64 >= BASE;
    high(&IN_IMAGE) && high(&*heap) && high(core::hint::black_box(&stack))
}
