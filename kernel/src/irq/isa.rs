//! The old ISA interrupt lines (keyboard, PS/2 mouse, COM1), routed through the IOAPIC to the boot CPU. The MADT
//! says which input of which IOAPIC a line reaches and how it signals.

use super::Handler;
use crate::{acpi, cpu};
use core::sync::atomic::{AtomicBool, Ordering};

/// Register `index` of an IOAPIC: selected at offset 0, read and written at offset 16.
fn register(base: u64, index: u32) -> *mut u32 {
    // SAFETY: the MADT's IOAPIC lies below 4 GiB, which is mapped uncached; the caller checked the address
    unsafe {
        crate::phys::ptr::<u32>(base).write_volatile(index);
        crate::phys::ptr::<u32>(base + 0x10)
    }
}

fn read(base: u64, index: u32) -> u32 {
    // SAFETY: as in `register`
    unsafe { register(base, index).read_volatile() }
}

fn write(base: u64, index: u32, value: u32) {
    // SAFETY: as in `register`
    unsafe { register(base, index).write_volatile(value) }
}

/// Sends ISA line `line` to `handler`. None without an IOAPIC for it: the device then stays polled.
/// Only for the boot CPU's start-up, one line at a time.
pub fn route(line: u8, name: &'static str, handler: Handler, data: u64) -> Option<u32> {
    let info = acpi::info()?;
    let destination = cpu::message_destination()?;
    // without an override the line is the global interrupt of the same number, edge triggered and active high
    let moved = info.overrides.iter().find(|o| o.source == line);
    let (gsi, flags) = moved.map_or((u32::from(line), 0), |o| (o.gsi, o.flags));
    let (base, input) = info.io_apics.iter().find_map(|apic| {
        let base = u64::from(apic.address);
        if base == 0 || !base.is_multiple_of(16) {
            return None;
        }
        let input = gsi.checked_sub(apic.gsi_base)?;
        let last = read(base, 1) >> 16 & 0xFF;
        (input <= last).then_some((base, input))
    })?;
    let vector = super::register(name, handler, data)?;
    let active_low = u32::from(flags & 3 == 3);
    let level = u32::from(flags >> 2 & 3 == 3);
    write(base, 0x11 + 2 * input, destination << 24);
    write(base, 0x10 + 2 * input, vector | active_low << 13 | level << 15);
    super::set_mask(vector, mask, base << 8 | u64::from(input));
    Some(vector)
}

/// Masks an input of an IOAPIC (an interrupt storm): its register address << 8 | input. Runs in interrupt context, maybe on two CPUs at
/// once: the select-then-access pair of registers is guarded by a flag, which `route` (start-up only) does not need.
fn mask(line: u64) {
    let (base, input) = (line >> 8, (line & 0xFF) as u32);
    static BUSY: AtomicBool = AtomicBool::new(false);
    while BUSY.swap(true, Ordering::Acquire) {
        core::hint::spin_loop();
    }
    let index = 0x10 + 2 * input;
    write(base, index, read(base, index) | 1 << 16);
    BUSY.store(false, Ordering::Release);
}
