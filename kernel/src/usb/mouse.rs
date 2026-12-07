//! USB HID pointers: boot mice and tablets (absolute position). One transfer is kept queued on the interrupt
//! endpoint.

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
    /// `None`: a boot mouse, relative movement.
    tablet: Option<hid::Layout>,
    pub reports: u64,
}

impl Mouse {
    fn event(&mut self, length: usize) -> Option<Event> {
        let r = self.report.bytes().get(..length.min(self.length as usize))?;
        match &self.tablet {
            Some(layout) => {
                let (x, y, buttons, wheel) = layout.read(r)?;
                Some(Event { dx: 0, dy: 0, buttons, absolute: Some((x, y)), wheel: wheel.into() })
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
        if c.submit(self.device, self.endpoint, self.report.addr(), self.length).is_err() {
            self.errors = 3;
        }
    }
}

/// Reads the report descriptor of a HID interface and looks for an absolute pointer in it.
fn tablet_layout(c: &mut Controller, device: usize, interface: u8) -> Option<hid::Layout> {
    let mut descriptor = [0u8; 512];
    let length = c.control(device, 0x81, 6, 0x2200, interface as u16, &mut descriptor).ok()?;
    hid::absolute_pointer(descriptor.get(..length)?)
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
    let tablet = if boot { None } else { Some(tablet_layout(c, device, interface.number)?) };
    if boot {
        let _ = c.control(device, 0x21, 0x0B, 0, interface.number as u16, &mut []); // boot protocol
    }
    let _ = c.control(device, 0x21, 0x0A, 0, interface.number as u16, &mut []); // report on change
    let report = Dma::new(4096)?;
    let length = ((packet & 0x7FF) as u32).clamp(3, 64);
    c.submit(device, endpoint, report.addr(), length).ok()?;
    c.devices[device].drivers.push(if boot { "mouse" } else { "tablet" });
    Some(Mouse { controller, device, endpoint, length, errors: 0, report, tablet, reports: 0 })
}
