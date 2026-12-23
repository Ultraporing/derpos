//! Controller start: BIOS handover, reset and ring setup.

use super::*;
use crate::irq::{Claim, Handler};

/// Interrupt moderation per interrupter, in 250 ns steps: at most one message per interval, the first one after a
/// quiet time at once. Ring 0 (transfers a thread waits for): 40 us, like Linux; ring 1 (key and pointer reports): 1 ms,
/// the fastest a full-speed device polls.
const MODERATION: [u32; 2] = [160, 4000];

/// BIOS handover and the USB major version of each port.
fn extended_capabilities(cap: usize, hcc1: u32, port_major: &mut [u8; 256]) {
    let mut offset = (hcc1 >> 16) as usize * 4;
    for _ in 0..64 {
        if offset == 0 {
            break;
        }
        let v = read32(cap + offset);
        if v & 0xFF == 1 {
            write32(cap + offset, v | 1 << 24); // OS owned semaphore
            if !wait(cap + offset, 1 << 16, 0, 1000) {
                println!("xhci: BIOS does not release the controller, taking it");
                write32(cap + offset, read32(cap + offset) & !(1 << 16) | 1 << 24);
            }
            // SMIs off, status bits cleared
            write32(cap + offset + 4, read32(cap + offset + 4) & !0xE011 | 0xE000_0000);
        } else if v & 0xFF == 2 {
            let ports = read32(cap + offset + 8);
            let (first, count) = ((ports & 0xFF) as usize, (ports >> 8 & 0xFF) as usize);
            for p in first..(first + count).min(256) {
                port_major[p] = (v >> 24) as u8;
            }
        }
        let next = (v >> 8 & 0xFF) as usize;
        offset = if next != 0 { offset + next * 4 } else { 0 };
    }
}

// The handlers run in interrupt context: acknowledge and wake. `interrupter` is the register set of the message;
// the events are read by whoever waits for them. Nothing the controller wrote is used here: a message vector belongs
// to this controller alone, and one from an interrupter that is switched off (a controller given up) is not claimed.

/// Clears the interrupter's pending flag; false if the interrupter is not enabled.
fn acknowledge(interrupter: u64) -> bool {
    let at = interrupter as usize;
    if read32(at) & 2 == 0 {
        return false;
    }
    write32(at, 3);
    true
}

/// Message 0 with a second one beside it: only threads that wait for a transfer or a command.
fn waited_for(interrupter: u64) -> Claim {
    if !acknowledge(interrupter) {
        return Claim::NotMine;
    }
    crate::task::wake(interrupter as usize - 0x20); // the key: the runtime registers
    Claim::Woke
}

/// Message 1: a device sent something by itself.
fn sent_by_device(interrupter: u64) -> Claim {
    if !acknowledge(interrupter) {
        return Claim::NotMine;
    }
    crate::input::kick()
}

/// Only one message: it may be either.
fn either(interrupter: u64) -> Claim {
    match waited_for(interrupter) {
        Claim::NotMine => Claim::NotMine,
        _ => crate::input::kick(),
    }
}

pub fn start(function: pci::Function) -> Option<Controller> {
    let bar = function.read(0x10);
    let mut base = (bar & !0xF) as u64;
    if bar & 6 == 4 {
        base |= (function.read(0x14) as u64) << 32;
    }
    if base == 0 {
        return None;
    }
    function.write(4, function.read(4) & 0xFFFF | 6);
    // Intel 7/8/9 series: route the shared ports from EHCI to xHCI
    let id = function.read(0);
    if id & 0xFFFF == 0x8086 && [0x1E31, 0x8C31, 0x9C31, 0x8CB1, 0x9CB1].contains(&(id >> 16)) {
        function.write(0xD8, function.read(0xDC));
        function.write(0xD0, function.read(0xD4));
    }

    let cap = crate::phys::phys_to_virt(base) as usize;
    let (hcs1, hcs2, hcc1) = (read32(cap + 4), read32(cap + 8), read32(cap + 0x10));
    let op = cap + (read32(cap) & 0xFF) as usize;
    let max_slots = hcs1 & 0xFF;
    let ports = (hcs1 >> 24) as usize;
    let mut port_major = [0; 256];
    extended_capabilities(cap, hcc1, &mut port_major);

    write32(op + USBCMD, read32(op + USBCMD) & !1);
    if !wait(op + USBSTS, 1, 1, 100) {
        println!("xhci: controller does not halt");
    }
    write32(op + USBCMD, 2);
    delay_ms(2);
    if !wait(op + USBCMD, 2, 0, 1000) || !wait(op + USBSTS, 1 << 11, 0, 1000) {
        println!("xhci: reset failed");
        return None;
    }
    if read32(op + PAGESIZE) & 1 == 0 {
        println!("xhci: 4 KiB pages not supported");
        return None;
    }

    let mut dcbaa = Dma::new(4096)?;
    // Controllers without 64-bit addressing: the heap hands out low memory
    // first, so a page above 4 GiB here means DMA would not work.
    if hcc1 & 1 == 0 && dcbaa.phys() >> 32 != 0 {
        println!("xhci: controller cannot address this memory");
        return None;
    }
    let mut table = Dma::new(4096)?;
    let command_ring = Ring::new()?;
    let mut tables = Vec::new();
    let scratch = ((hcs2 >> 27 & 0x1F) | (hcs2 >> 16 & 0x3E0)) as usize;
    if scratch > 0 {
        let mut array = Dma::new((scratch * 8).next_multiple_of(4096))?;
        for i in 0..scratch {
            let page = Dma::new(4096)?;
            array.write32(i * 8, page.phys() as u32);
            array.write32(i * 8 + 4, (page.phys() >> 32) as u32);
            tables.push(page);
        }
        dcbaa.write32(0, array.phys() as u32);
        dcbaa.write32(4, (array.phys() >> 32) as u32);
        tables.push(array);
    }
    let runtime = cap + (read32(cap + 0x18) & !0x1F) as usize;
    write32(op + CONFIG, read32(op + CONFIG) & !0xFF | max_slots);
    write64(op + DCBAAP, dcbaa.phys());
    write64(op + CRCR, command_ring.head());
    // Two messages (and two rings) where the controller and its MSI-X table have them, else one; without MSI or
    // MSI-X everything stays polled.
    let second = if hcs1 >> 8 & 0x7FF >= 2 {
        function.message_interrupt_at(1, "xhci input", sent_by_device, (runtime + 0x40) as u64).is_some()
    } else {
        false
    };
    let first: Handler = if second { waited_for } else { either };
    let interrupt = function.message_interrupt("xhci", first, (runtime + 0x20) as u64).is_some();
    let mut rings = Vec::new();
    for n in 0..if second && interrupt { 2 } else { 1 } {
        let page = Dma::new(4096)?;
        // the segment table: one segment, kept in the second half of the same table page
        let entry = 2048 + n * 64;
        table.write32(entry, page.phys() as u32);
        table.write32(entry + 4, (page.phys() >> 32) as u32);
        table.write32(entry + 8, RING_TRBS as u32);
        let registers = runtime + 0x20 + n * 32;
        write32(registers + 8, 1); // segment table size
        write64(registers + 0x18, page.phys());
        write64(registers + 0x10, table.phys() + entry as u64);
        if interrupt {
            write32(registers + 4, MODERATION[n]);
            write32(registers, 3); // clear pending, enable
        }
        rings.push(EventRing { page, index: 0, cycle: 1, registers });
    }
    tables.push(table);
    write32(op + USBCMD, if interrupt { 5 } else { 1 }); // run, and let the interrupters through

    let mut controller = Controller {
        function,
        op,
        runtime,
        doorbells: cap + (read32(cap + 0x14) & !3) as usize,
        context_size: if hcc1 & 4 != 0 { 64 } else { 32 },
        max_slots,
        ports,
        max_psa: match hcc1 >> 12 & 15 {
            0 => 0,
            n => n as u8 + 1,
        },
        port_major,
        dcbaa,
        command_ring,
        rings,
        command_trb: 0,
        command_result: None,
        dead: false,
        interrupt,
        devices: Vec::new(),
        fresh: Vec::new(),
        removed: Vec::new(),
        #[cfg(feature = "linux-drivers")]
        lx_lost: false,
        next_look: 0,
        next_hub_look: 0,
        settle: [0; 256],
        _tables: tables,
    };
    if !wait(op + USBSTS, 1, 0, 1000) {
        println!("xhci: controller does not start");
        core::mem::forget(controller); // it may still access its memory
        return None;
    }
    for p in 1..=ports {
        let sc = op + 0x400 + 0x10 * (p - 1);
        if read32(sc) & PP == 0 {
            write32(sc, read32(sc) & KEEP | PP);
        }
    }
    delay_ms(300); // power good, connect debounce, link training
    for p in 1..=ports.min(255) {
        controller.attach(p);
    }
    Some(controller)
}
