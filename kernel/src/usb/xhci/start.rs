//! Controller start: BIOS handover, reset and ring setup.

use super::*;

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

/// Runs in interrupt context: acknowledge and wake. The events are read by whoever waits for them.
fn event_interrupt(runtime: u64) -> bool {
    write32(runtime as usize + 0x20, 3);
    crate::task::wake(runtime as usize);
    crate::task::wake(crate::task::DESKTOP_KEY);
    true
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

    let cap = base as usize;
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
    if hcc1 & 1 == 0 && dcbaa.addr() >> 32 != 0 {
        println!("xhci: controller cannot address this memory");
        return None;
    }
    let mut table = Dma::new(4096)?;
    let events = Dma::new(4096)?;
    let command_ring = Ring::new()?;
    let mut tables = Vec::new();
    let scratch = ((hcs2 >> 27 & 0x1F) | (hcs2 >> 16 & 0x3E0)) as usize;
    if scratch > 0 {
        let mut array = Dma::new((scratch * 8).next_multiple_of(4096))?;
        for i in 0..scratch {
            let page = Dma::new(4096)?;
            array.write32(i * 8, page.addr() as u32);
            array.write32(i * 8 + 4, (page.addr() >> 32) as u32);
            tables.push(page);
        }
        dcbaa.write32(0, array.addr() as u32);
        dcbaa.write32(4, (array.addr() >> 32) as u32);
        tables.push(array);
    }
    table.write32(0, events.addr() as u32);
    table.write32(4, (events.addr() >> 32) as u32);
    table.write32(8, RING_TRBS as u32);

    let runtime = cap + (read32(cap + 0x18) & !0x1F) as usize;
    write32(op + CONFIG, read32(op + CONFIG) & !0xFF | max_slots);
    write64(op + DCBAAP, dcbaa.addr());
    write64(op + CRCR, command_ring.head());
    write32(runtime + 0x28, 1); // event ring segment table size
    write64(runtime + 0x38, events.addr());
    write64(runtime + 0x30, table.addr());
    tables.push(table);
    // one message for the only event ring; without MSI or MSI-X everything stays polled
    let interrupt = function.message_interrupt(event_interrupt, runtime as u64).is_some();
    if interrupt {
        write32(runtime + 0x24, 0); // no moderation delay
        write32(runtime + 0x20, 3); // interrupter 0: clear pending, enable
    }
    write32(op + USBCMD, if interrupt { 5 } else { 1 }); // run, and let the interrupter through

    let mut controller = Controller {
        function,
        op,
        runtime,
        doorbells: cap + (read32(cap + 0x14) & !3) as usize,
        context_size: if hcc1 & 4 != 0 { 64 } else { 32 },
        max_slots,
        ports,
        port_major,
        dcbaa,
        command_ring,
        events,
        event_index: 0,
        event_cycle: 1,
        command_trb: 0,
        command_result: None,
        dead: false,
        interrupt,
        devices: Vec::new(),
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
