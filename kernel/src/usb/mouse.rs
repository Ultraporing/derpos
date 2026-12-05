//! USB HID boot mouse. One transfer is kept queued on the interrupt endpoint.

use super::xhci::{self, Controller};
use crate::dma::Dma;
use crate::gui::mouse::Event;
use crate::println;
use alloc::collections::VecDeque;

pub struct Mouse {
    pub controller: usize,
    device: usize,
    endpoint: u8,
    length: u32,
    errors: u8,
    report: Dma,
    pub reports: u64,
}

impl Mouse {
    pub fn poll(&mut self, c: &mut Controller, events: &mut VecDeque<Event>) {
        if self.errors >= 3 {
            return;
        }
        match c.result(self.device, self.endpoint) {
            Ok(None) => return,
            Ok(Some(length)) => {
                self.errors = 0;
                // buttons, x, y; anything after that is not part of the boot report
                if length >= 3 {
                    self.reports += 1;
                    let r = self.report.bytes();
                    let event = Event { dx: r[1] as i8 as i32, dy: r[2] as i8 as i32, left: r[0] & 1 != 0 };
                    if events.len() >= 256 {
                        events.pop_front();
                    }
                    events.push_back(event);
                }
            }
            Err(_) => {
                self.errors += 1;
                if self.errors >= 3 {
                    println!("usb mouse: too many errors, ignored from now on");
                    return;
                }
            }
        }
        if c.submit(self.device, self.endpoint, self.report.addr(), self.length).is_err() {
            self.errors = 3;
        }
    }
}

/// Takes the device if it has a boot mouse interface.
pub fn start(c: &mut Controller, controller: usize, device: usize) -> Option<Mouse> {
    if c.devices[device].dead {
        return None;
    }
    let interface = xhci::interfaces(&c.devices[device].config).into_iter().find(|i| i.class == [3, 1, 2])?;
    let (endpoint, packet) = interface.endpoint(3, true)?;
    if c.configure(device, &interface).is_err() {
        println!("usb mouse: configuration failed");
        return None;
    }
    let _ = c.control(device, 0x21, 0x0B, 0, interface.number as u16, &mut []); // boot protocol
    let _ = c.control(device, 0x21, 0x0A, 0, interface.number as u16, &mut []); // report on change
    let report = Dma::new(4096)?;
    let length = ((packet & 0x7FF) as u32).clamp(3, 64);
    c.submit(device, endpoint, report.addr(), length).ok()?;
    c.devices[device].drivers.push("mouse");
    Some(Mouse { controller, device, endpoint, length, errors: 0, report, reports: 0 })
}
