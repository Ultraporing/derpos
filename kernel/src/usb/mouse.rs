//! USB HID pointers: mice and tablets, read as their report descriptor says (`hid`); a mouse whose descriptor is not
//! understood is switched to the boot protocol. One transfer is kept queued on the interrupt endpoint.

use super::hid;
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
    /// `None`: boot protocol.
    layout: Option<hid::Layout>,
    pub reports: u64,
}

impl Mouse {
    pub fn is(&self, controller: usize, device: usize) -> bool {
        (self.controller, self.device) == (controller, device)
    }

    fn event(&mut self, length: usize) -> Option<Event> {
        let r = self.report.bytes().get(..length.min(self.length as usize))?;
        match &self.layout {
            Some(layout) => {
                let hid::Report { x, y, buttons, wheel } = layout.read(r)?;
                Some(if layout.relative {
                    // a report may hold 32 bits: what is added to a position stays small
                    let (x, y) = (x.clamp(-32767, 32767), y.clamp(-32767, 32767));
                    Event { dx: x, dy: y, buttons, absolute: None, wheel }
                } else {
                    Event { dx: 0, dy: 0, buttons, absolute: Some((x as u16, y as u16)), wheel }
                })
            }
            // buttons, x, y; a wheel mouse adds its steps
            None => match *r {
                [buttons, x, y, ref more @ ..] => {
                    let wheel = more.first().map_or(0, |&w| i32::from(w as i8));
                    let (dx, dy) = (i32::from(x as i8), i32::from(y as i8));
                    Some(Event { dx, dy, buttons: buttons & 7, absolute: None, wheel })
                }
                _ => None,
            },
        }
    }

    pub fn poll(&mut self, c: &mut Controller, events: &mut VecDeque<Event>) {
        if self.errors >= 3 {
            return;
        }
        match c.result(self.device, self.endpoint) {
            Ok(None) => return,
            Ok(Some(length)) => {
                self.errors = 0;
                if let Some(event) = self.event(length as usize) {
                    self.reports += 1;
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
        if c.submit(self.device, self.endpoint, self.report.phys(), self.length).is_err() {
            self.errors = 3;
        }
    }
}

/// Reads the report descriptor of a HID interface and looks for a pointer in it.
fn report_layout(c: &mut Controller, device: usize, interface: u8) -> Option<hid::Layout> {
    let mut descriptor = [0u8; 1024];
    let length = c.control(device, 0x81, 6, 0x2200, interface as u16, &mut descriptor).ok()?;
    hid::pointer(descriptor.get(..length)?)
}

/// Takes the device if it has a boot mouse interface or is a tablet.
pub fn start(c: &mut Controller, controller: usize, device: usize) -> Option<Mouse> {
    if c.devices[device].dead {
        return None;
    }
    let interfaces = xhci::interfaces(&c.devices[device].config);
    let mouse = interfaces.iter().position(|i| i.class == [3, 1, 2]);
    let at = mouse.or_else(|| interfaces.iter().position(|i| i.class[0] == 3 && i.class[1] == 0))?;
    let interface = interfaces.into_iter().nth(at)?;
    let boot = interface.class == [3, 1, 2];
    let (endpoint, packet) = interface.endpoint(3, true)?;
    if c.configure(device, &interface).is_err() {
        println!("usb mouse: configuration failed");
        return None;
    }
    let layout = report_layout(c, device, interface.number);
    // a device that is no boot mouse is only a pointer if it says so itself, and then an absolute one: keyboards and
    // other devices have such interfaces too
    if !boot && layout.as_ref().is_none_or(|l| l.relative) {
        return None;
    }
    if boot {
        // 1: the reports as described, 0: the boot protocol
        let protocol = u16::from(layout.is_some());
        let _ = c.control(device, 0x21, 0x0B, protocol, interface.number as u16, &mut []);
    }
    let _ = c.control(device, 0x21, 0x0A, 0, interface.number as u16, &mut []); // report on change
    let report = Dma::new(4096)?;
    let length = ((packet & 0x7FF) as u32).clamp(3, 64);
    c.submit(device, endpoint, report.phys(), length).ok()?;
    let tablet = layout.as_ref().is_some_and(|l| !l.relative);
    c.devices[device].drivers.push(if tablet { "tablet" } else { "mouse" });
    Some(Mouse { controller, device, endpoint, length, errors: 0, report, layout, reports: 0 })
}
