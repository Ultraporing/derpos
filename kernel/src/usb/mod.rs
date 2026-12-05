//! USB: xHCI host controller (xhci.rs) with keyboard, mouse and mass storage
//! drivers.
//! Everything is polled. Root ports only: no hubs, no hot plug, no key repeat.

mod keyboard;
mod mouse;
mod storage;
mod xhci;

use crate::gui::mouse::Event;
use crate::sync::Mutex;
use crate::{block, cpu, pci, println};
use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec::Vec;
use keyboard::Keyboard;
use mouse::Mouse;
use xhci::Controller;

struct Usb {
    controllers: Vec<Controller>,
    keyboards: Vec<Keyboard>,
    typed: VecDeque<u8>,
    mice: Vec<Mouse>,
    moved: VecDeque<Event>,
}

static USB: Mutex<Usb> = Mutex::new(Usb {
    controllers: Vec::new(),
    keyboards: Vec::new(),
    typed: VecDeque::new(),
    mice: Vec::new(),
    moved: VecDeque::new(),
});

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
                if let Some(m) = mouse::start(&mut controller, index, device) {
                    usb.mice.push(m);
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
    let Usb { controllers, keyboards, typed, .. } = &mut *usb;
    for k in keyboards {
        k.poll(&mut controllers[k.controller], typed);
    }
    typed.pop_front()
}

/// Next report of a USB mouse.
pub fn get_mouse() -> Option<Event> {
    let mut usb = USB.lock();
    let Usb { controllers, mice, moved, .. } = &mut *usb;
    for m in mice {
        m.poll(&mut controllers[m.controller], moved);
    }
    moved.pop_front()
}

pub fn has_mouse() -> bool {
    !USB.lock().mice.is_empty()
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
    let reports: u64 = usb.mice.iter().map(|m| m.reports).sum();
    if reports > 0 {
        println!("USB mouse reports received: {reports}");
    }
}
