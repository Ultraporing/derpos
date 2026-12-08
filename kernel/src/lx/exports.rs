//! The functions the emulation layer calls (lx/derp.h). They follow the Linux calling convention, which keeps the
//! stack 8 byte aligned only; the loader's stubs align it (so no function here takes more than six arguments).

use crate::pci;
use alloc::alloc::{Layout, alloc_zeroed, dealloc};
use alloc::vec::Vec;

/// In front of each allocation: its size, so that `dk_free` needs only the pointer.
const HEADER: usize = 16;

extern "sysv64" fn dk_log(text: *const u8, length: usize) {
    // SAFETY: the module's promise; drivers are kernel code
    let bytes = unsafe { core::slice::from_raw_parts(text, length.min(1024)) };
    crate::println!("{}", alloc::string::String::from_utf8_lossy(bytes));
}

extern "sysv64" fn dk_alloc(size: usize) -> *mut u8 {
    let Some(layout) = size.checked_add(HEADER).and_then(|n| Layout::from_size_align(n, HEADER).ok()) else {
        return core::ptr::null_mut();
    };
    // SAFETY: the layout has a non-zero size
    let start = unsafe { alloc_zeroed(layout) };
    if start.is_null() {
        return start;
    }
    // SAFETY: the header lies within the allocation
    unsafe {
        start.cast::<usize>().write(size);
        start.add(HEADER)
    }
}

extern "sysv64" fn dk_free(memory: *mut u8) {
    if memory.is_null() {
        return;
    }
    // SAFETY: `memory` came from `dk_alloc`, so the header is in front of it
    unsafe {
        let start = memory.sub(HEADER);
        let size = start.cast::<usize>().read();
        dealloc(start, Layout::from_size_align_unchecked(size + HEADER, HEADER));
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

fn function(index: u32) -> Option<pci::Function> {
    let mut all = Vec::new();
    pci::for_each(|f| all.push(f));
    all.get(index as usize).copied()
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

extern "sysv64" fn dk_pci_bar(index: u32, bar: u32, start: *mut u64, io: *mut i32) -> u64 {
    let Some((address, size, ports)) = function(index).and_then(|f| f.bar(bar)) else { return 0 };
    // SAFETY: the emulation layer passes places for both
    unsafe {
        start.write(address);
        io.write(ports as i32);
    }
    size
}

pub fn address(name: &str) -> Option<u64> {
    Some(match name {
        "dk_log" => dk_log as *const () as u64,
        "dk_alloc" => dk_alloc as *const () as u64,
        "dk_free" => dk_free as *const () as u64,
        "dk_pci_get" => dk_pci_get as *const () as u64,
        "dk_pci_bar" => dk_pci_bar as *const () as u64,
        _ => return None,
    })
}
