//! USB: xHCI host controller (xhci.rs) with keyboard and mass storage drivers.
//! Everything is polled. Root ports only: no hubs, no hot plug, no key repeat.

mod keyboard;
mod storage;
mod xhci;

use crate::sync::Lock;
use crate::{block, cpu, pci, println};
use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec::Vec;
use keyboard::Keyboard;
use xhci::Controller;

struct Usb {
    controllers: Vec<Controller>,
    keyboards: Vec<Keyboard>,
    typed: VecDeque<u8>,
}

static USB: Lock<Usb> = Lock::new(Usb { controllers: Vec::new(), keyboards: Vec::new(), typed: VecDeque::new() });

pub fn delay_ms(ms: u64) {
    let end = cpu::Deadline::after_ms(ms);
    while !end.expired() {
        core::hint::spin_loop();
    }
}

pub fn init() {
    let mut functions = Vec::new();
    pci::for_each(|f| {
        if f.class() == 0x0C0330 {
            functions.push(f);
        }
    });
    let mut disks = Vec::new();
    {
        let mut usb = USB.lock();
        for f in functions {
            let Some(mut controller) = xhci::start(f) else { continue };
            let index = usb.controllers.len();
            for device in 0..controller.devices.len() {
                if let Some(k) = keyboard::start(&mut controller, index, device) {
                    usb.keyboards.push(k);
                }
                if let Some(d) = storage::start(&mut controller, index, device) {
                    disks.push(d);
                }
                controller.describe_new(device);
            }
            usb.controllers.push(controller);
        }
    }
    for d in disks {
        block::register(Arc::new(d));
    }
}

/// Next character typed on a USB keyboard (CP437).
pub fn get_char() -> Option<u8> {
    let mut usb = USB.lock();
    let Usb { controllers, keyboards, typed } = &mut *usb;
    for k in keyboards {
        k.poll(&mut controllers[k.controller], typed);
    }
    typed.pop_front()
}

pub fn list() {
    let usb = USB.lock();
    if usb.controllers.is_empty() {
        println!("no xHCI controller");
    }
    for c in &usb.controllers {
        c.list();
    }
    let reports: u64 = usb.keyboards.iter().map(|k| k.reports).sum();
    if reports > 0 {
        println!("USB keyboard reports received: {reports}");
    }
}
