//! The functions the emulation layer calls (lx/derp.h). They follow the Linux calling convention, which keeps the
//! stack 8 byte aligned only; the loader's stubs align it (so no function here takes more than six arguments).

use crate::pci;
use crate::sync::Lock;
use alloc::alloc::{Layout, alloc_zeroed, dealloc};
use alloc::collections::VecDeque;
use alloc::vec::Vec;

// The drivers take a pointer for the physical address (lx/derp.h), and their code runs in the identity map
// (`super::code`): what they are given is the identity pointer of the heap memory, not the one in the physical map.

/// In front of each allocation: its size and alignment, so that `dk_free` needs only the pointer.
const HEADER: usize = 16;

extern "sysv64" fn dk_log(text: *const u8, length: usize) {
    // SAFETY: the module's promise; drivers are kernel code
    let bytes = unsafe { core::slice::from_raw_parts(text, length.min(16 * 1024)) };
    crate::println!("{}", alloc::string::String::from_utf8_lossy(bytes));
}

extern "sysv64" fn dk_alloc(size: usize, align: usize) -> *mut u8 {
    allocate(size, align, u64::MAX)
}

/// The same for a device that reaches the addresses up to `mask` only.
extern "sysv64" fn dk_alloc_dma(size: usize, align: usize, mask: u64) -> *mut u8 {
    allocate(size, align, mask.saturating_add(1))
}

/// Zeroed memory below the physical address `limit`, as its physical address; null if it would eat into the kernel's
/// reserve or there is none.
fn allocate(size: usize, align: usize, limit: u64) -> *mut u8 {
    let align = align.clamp(HEADER, 1 << 16);
    if size > crate::mem::spare() {
        return core::ptr::null_mut();
    }
    let Some(layout) = size.checked_add(align).and_then(|n| Layout::from_size_align(n, align).ok()) else {
        return core::ptr::null_mut();
    };
    let start = if limit == u64::MAX {
        // SAFETY: the layout has a non-zero size
        unsafe { alloc_zeroed(layout) }
    } else {
        crate::mem::alloc_below(layout, limit)
    };
    if start.is_null() {
        return start;
    }
    // SAFETY: `align` is at least the header's size, so the header lies within the allocation
    unsafe {
        let memory = start.add(align);
        memory.sub(HEADER).cast::<[usize; 2]>().write([size, align]);
        crate::phys::of(memory) as *mut u8
    }
}

extern "sysv64" fn dk_free(memory: *mut u8) {
    if memory.is_null() {
        return;
    }
    let memory = crate::phys::ptr::<u8>(memory as u64);
    // SAFETY: `memory` came from `dk_alloc`, so the header is in front of it
    unsafe {
        let [size, align] = memory.sub(HEADER).cast::<[usize; 2]>().read();
        dealloc(memory.sub(align), Layout::from_size_align_unchecked(size + align, align));
    }
}

/// `struct dk_pci`
#[repr(C)]
struct PciInfo {
    vendor: u16,
    device: u16,
    sub_vendor: u16,
    sub_device: u16,
    class: u32,
    bus: u8,
    devfn: u8,
    revision: u8,
}

type Bar = Option<(u64, u64, bool)>;

/// The PCI functions and their base address registers, read once before any driver runs: asking for a size turns the
/// device off for a moment, and looking through all buses for each access would take too long.
static FUNCTIONS: Lock<Vec<(pci::Function, [Bar; 6])>> = Lock::new(Vec::new());

fn entry(index: u32) -> Option<(pci::Function, [Bar; 6])> {
    let mut all = FUNCTIONS.lock();
    if all.is_empty() {
        let mut found = Vec::new();
        pci::for_each(|f| found.push(f));
        all.extend(found.into_iter().map(|f| (f, core::array::from_fn(|bar| f.bar(bar as u32)))));
    }
    all.get(index as usize).copied()
}

fn function(index: u32) -> Option<pci::Function> {
    entry(index).map(|e| e.0)
}

extern "sysv64" fn dk_pci_get(index: u32, out: *mut PciInfo) -> i32 {
    let Some(f) = function(index) else { return -1 };
    let (id, class, sub) = (f.read(0), f.read(8), f.read(0x2C));
    let (bus, device, number) = f.location();
    let info = PciInfo {
        vendor: id as u16,
        device: (id >> 16) as u16,
        sub_vendor: sub as u16,
        sub_device: (sub >> 16) as u16,
        class: class >> 8,
        bus: bus as u8,
        devfn: (device << 3 | number) as u8,
        revision: class as u8,
    };
    // SAFETY: the emulation layer passes a `struct dk_pci`
    unsafe { out.write(info) };
    0
}

/// The vendor ID of the function `index`.
pub(super) fn vendor(index: u32) -> Option<u16> {
    function(index).map(|f| f.read(0) as u16)
}

/// The function one of whose memory BARs holds the physical address `at`.
pub(super) fn holding(at: u64) -> Option<u32> {
    (0..).map_while(|index| entry(index).map(|e| (index, e.1))).find_map(|(index, bars)| {
        let holds = |b: &Bar| b.is_some_and(|(start, size, ports)| !ports && at >= start && at - start < size);
        bars.iter().any(holds).then_some(index)
    })
}

extern "sysv64" fn dk_pci_bar(index: u32, bar: u32, start: *mut u64, io: *mut i32) -> u64 {
    let Some((address, size, ports)) = entry(index).and_then(|e| e.1.get(bar as usize).copied().flatten()) else {
        return 0;
    };
    // SAFETY: the emulation layer passes places for both
    unsafe {
        start.write(address);
        io.write(ports as i32);
    }
    size
}

/// A Linux driver's device sends one MSI message. It may come at any time, so the DerpOS handler only wakes the
/// layer's interrupt thread and the network's waiter (which run the driver's handler on the modules' processor); it cannot ask the device whether the
/// message is its own, so it always claims it.
fn lx_message(index: u64) -> crate::irq::Claim {
    if let Some(count) = MSIS.get(index as usize) {
        count.fetch_add(1, core::sync::atomic::Ordering::SeqCst);
    }
    super::threads::interrupt(); // the layer's interrupt thread
    crate::net::arrived()
}

/// The counters of messages: the first `DEVICES` are a device's MSI (by its index), the others one MSI-X vector each.
static MSIS: [core::sync::atomic::AtomicU64; DEVICES + VECTORS] =
    [const { core::sync::atomic::AtomicU64::new(0) }; DEVICES + VECTORS];
const DEVICES: usize = 64;
/// MSI-X vectors the drivers may route: more than DerpOS has interrupt vectors for them.
const VECTORS: usize = 192;
/// The routed MSI-X entries, in the order of their counters: (device, entry).
static ROUTED_VECTORS: Lock<Vec<(u32, u32)>> = Lock::new(Vec::new());

/// A vector of MSI-X: only the layer's interrupt thread is woken.
fn lx_vector(slot: u64) -> crate::irq::Claim {
    if let Some(count) = MSIS.get(slot as usize) {
        count.fetch_add(1, core::sync::atomic::Ordering::SeqCst);
    }
    super::threads::interrupt();
    crate::irq::Claim::Woke
}

extern "sysv64" fn dk_pci_msix(index: u32, entry: u32) -> i32 {
    let Some(f) = function(index) else { return -1 };
    let mut routed = ROUTED_VECTORS.lock();
    // enabled again after a driver gave the vectors back: the routing stays
    if let Some(n) = routed.iter().position(|&v| v == (index, entry)) {
        return (DEVICES + n) as i32;
    }
    let slot = DEVICES + routed.len();
    if slot >= DEVICES + VECTORS || f.capability(0x11).is_none() {
        return -1;
    }
    if f.message_interrupt_at(entry, "linux driver", lx_vector, slot as u64).is_none() {
        return -1;
    }
    routed.push((index, entry));
    slot as i32
}

extern "sysv64" fn dk_pci_taken(index: u32) -> i32 {
    // of the virtio devices only the GPU is for the Linux drivers: DerpOS drives the others
    let (id, class) = function(index).map_or((!0, 0), |f| (f.read(0), (f.read(8) >> 24) as u8));
    // and `lxmod gpu` or `lxmod nvidia` load their drivers only to test them: a card in the machine is left alone
    let tested = super::gpu::withheld(id as u16, class);
    i32::from(tested || (id & 0xFFFF == 0x1AF4 && id >> 16 != 0x1050))
}

extern "sysv64" fn dk_msi_count(index: u32) -> u64 {
    MSIS.get(index as usize).map_or(0, |count| count.load(core::sync::atomic::Ordering::SeqCst))
}

/// Devices whose MSI is routed already (bit per index): drivers enable it again after a self-test, which must not
/// take another vector each time (`pci_disable_msi` leaves it routed).
static MSI_ROUTED: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

extern "sysv64" fn dk_pci_msi(index: u32) -> i32 {
    use core::sync::atomic::Ordering;
    let Some(f) = function(index) else { return -1 };
    let bit = 1u64.checked_shl(index).unwrap_or(0);
    if bit != 0 && MSI_ROUTED.load(Ordering::Acquire) & bit != 0 {
        return 0;
    }
    if bit == 0 || f.capability(0x05).is_none() || f.msi_interrupt("linux driver", lx_message, index.into()).is_none() {
        return -1;
    }
    MSI_ROUTED.fetch_or(bit, Ordering::AcqRel);
    crate::net::set_interrupt(true);
    0
}

extern "sysv64" fn dk_time_ms() -> u64 {
    crate::cpu::rdtsc() / (crate::cpu::tsc_per_second() / 1000).max(1)
}

extern "sysv64" fn dk_delay_us(microseconds: u64) {
    let ticks = microseconds.min(10_000_000).saturating_mul(crate::cpu::tsc_per_second()) / 1_000_000;
    let end = crate::cpu::rdtsc().saturating_add(ticks);
    while crate::cpu::rdtsc() < end {
        core::hint::spin_loop();
    }
}

extern "sysv64" fn dk_pci_read(index: u32, offset: u32) -> u32 {
    function(index).map_or(!0, |f| f.read(offset))
}

/// The PCI functions a driver wrote the command register of (every driver does to enable its device).
static CLAIMED: Lock<Vec<(u32, u32, u32)>> = Lock::new(Vec::new());

/// Did a Linux driver enable this device? Then no driver of DerpOS may touch it.
pub fn claimed(f: pci::Function) -> bool {
    CLAIMED.lock().contains(&f.location())
}

extern "sysv64" fn dk_pci_write(index: u32, offset: u32, value: u32) {
    if let Some(f) = function(index) {
        f.write(offset, value);
        if offset == 4 && !claimed(f) {
            CLAIMED.lock().push(f.location());
        }
    }
}

/// The network devices the layer can run (`DK_NET_DEVICES` in lx/derp.h).
pub const NET_DEVICES: usize = 8;

/// Frames a device received, until the network stack takes them. One queue each: a card that waits must not
/// fill the one of the card in use.
pub static RECEIVED: Lock<[VecDeque<Vec<u8>>; NET_DEVICES]> = Lock::new([const { VecDeque::new() }; NET_DEVICES]);

extern "sysv64" fn dk_net_frame(device: u32, frame: *const u8, length: usize) {
    let mut queues = RECEIVED.lock();
    let Some(queue) = queues.get_mut(device as usize) else { return };
    if length <= 1514 && queue.len() < 256 {
        // SAFETY: the driver's packet
        queue.push_back(unsafe { core::slice::from_raw_parts(frame, length) }.to_vec());
        drop(queues);
        // the interrupt thread may have received it while the network sleeps
        crate::net::arrived();
    }
}

pub fn address(name: &str) -> Option<u64> {
    Some(match name {
        "dk_log" => dk_log as *const () as u64,
        "dk_alloc" => dk_alloc as *const () as u64,
        "dk_free" => dk_free as *const () as u64,
        "dk_alloc_dma" => dk_alloc_dma as *const () as u64,
        "dk_vmemmap" => super::pages::dk_vmemmap as *const () as u64,
        "dk_pages" => super::pages::dk_pages as *const () as u64,
        "dk_pages_head" => super::pages::dk_pages_head as *const () as u64,
        "dk_pages_free" => super::pages::dk_pages_free as *const () as u64,
        "dk_pages_split" => super::pages::dk_pages_split as *const () as u64,
        "dk_vmap" => super::pages::dk_vmap as *const () as u64,
        "dk_vunmap" => super::pages::dk_vunmap as *const () as u64,
        "dk_time_ms" => dk_time_ms as *const () as u64,
        "dk_delay_us" => dk_delay_us as *const () as u64,
        "dk_pci_read" => dk_pci_read as *const () as u64,
        "dk_pci_write" => dk_pci_write as *const () as u64,
        "dk_net_frame" => dk_net_frame as *const () as u64,
        "dk_pci_get" => dk_pci_get as *const () as u64,
        "dk_pci_bar" => dk_pci_bar as *const () as u64,
        "dk_pci_msi" => dk_pci_msi as *const () as u64,
        "dk_msi_count" => dk_msi_count as *const () as u64,
        "dk_pci_msix" => dk_pci_msix as *const () as u64,
        "dk_pci_taken" => dk_pci_taken as *const () as u64,
        _ => {
            let other = super::threads::address(name)
                .or_else(|| super::usbdk::address(name))
                .or_else(|| super::firmware::address(name))
                .or_else(|| super::nv::address(name))
                .or_else(|| super::hw::address(name));
            return other.or_else(|| crate::process::dri_address(name));
        }
    })
}
