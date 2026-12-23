//! The USB side of the Linux driver layer (`lx/emul/usb.c`): devices by number, control, bulk and interrupt
//! transfers. A device's number is its controller's number times 64 plus its entry in that controller's list.

use super::{USB, Usb, xhci};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

const PER_CONTROLLER: usize = 64;
/// Linux's errors (negated) that the layer passes back.
const EIO: i32 = 5;
const ENODEV: i32 = 19;
const EPIPE: i32 = 32;
const EINPROGRESS: i32 = 115;

/// How often in a row `poll` may find the USB lock taken before it waits for it, and how often it did.
const MISSES: u32 = 8;
static MISSED: AtomicU32 = AtomicU32::new(0);

fn locate(usb: &mut Usb, index: usize) -> Option<(&mut xhci::Controller, usize)> {
    let device = index % PER_CONTROLLER;
    usb.controllers.get_mut(index / PER_CONTROLLER).map(|c| (c, device))
}

/// The descriptors of the devices that are left to the layer: (device, configuration).
pub fn left() -> Vec<([u8; 18], Vec<u8>)> {
    let usb = USB.lock();
    let mut found = Vec::new();
    for c in usb.controllers.iter() {
        for device in 0..PER_CONTROLLER {
            if let Some((descriptor, config, _)) = c.lx_peek(device) {
                found.push((descriptor, config.to_vec()));
            }
        }
    }
    found
}

/// The device the layer was given by `info`; None once it is unplugged or its entry is reused.
fn owned(usb: &mut Usb, index: usize) -> Option<(&mut xhci::Controller, usize)> {
    locate(usb, index).filter(|(c, device)| c.lx_owns(*device))
}

/// The descriptors and speed of device `index`; the length of the configuration, or None.
pub fn info(index: usize, descriptor: &mut [u8], config: &mut [u8]) -> Option<(usize, u32)> {
    let mut usb = USB.lock();
    let (c, device) = locate(&mut usb, index)?;
    let (head, bytes, speed) = c.lx_claim(device)?;
    descriptor.get_mut(..18)?.copy_from_slice(&head);
    let n = bytes.len().min(config.len());
    config[..n].copy_from_slice(&bytes[..n]);
    Some((n, speed))
}

/// Is device `index` still the one `info` gave the layer?
pub fn present(index: usize) -> bool {
    owned(&mut USB.lock(), index).is_some()
}

pub fn control(index: usize, kind: u8, request: u8, value: u16, at: u16, data: &mut [u8]) -> i32 {
    let mut usb = USB.lock();
    let Some((c, device)) = owned(&mut usb, index) else { return -ENODEV };
    match c.control(device, kind, request, value, at, data) {
        Ok(n) => n as i32,
        Err(xhci::Error::Stalled) => -EPIPE,
        Err(_) => -EIO,
    }
}

pub fn set_config(index: usize, config: &[u8]) -> i32 {
    let mut usb = USB.lock();
    let Some((c, device)) = owned(&mut usb, index) else { return -ENODEV };
    if c.lx_set_config(device, config).is_ok() { 0 } else { -EIO }
}

pub fn select(index: usize, interface: u8, alt: u8) -> i32 {
    let mut usb = USB.lock();
    let Some((c, device)) = owned(&mut usb, index) else { return -ENODEV };
    if c.lx_select(device, interface, alt).is_ok() { 0 } else { -EIO }
}

pub fn submit(index: usize, endpoint: u8, buffer: u64, length: u32) -> i32 {
    let mut usb = USB.lock();
    match owned(&mut usb, index) {
        Some((c, device)) => c.submit(device, endpoint, crate::phys::virt_to_phys(buffer), length).map_or(-EIO, |_| 0),
        None => -ENODEV,
    }
}

/// -EINPROGRESS while the transfer goes, the bytes moved when it is done, or an error.
pub fn poll(index: usize, endpoint: u8) -> i32 {
    // somebody else is using USB (a disk transfer): look again at the next tick, but not for ever
    let mut usb = match USB.try_lock() {
        Some(usb) => usb,
        None if MISSED.fetch_add(1, Ordering::Relaxed) < MISSES => return -EINPROGRESS,
        None => USB.lock(),
    };
    MISSED.store(0, Ordering::Relaxed);
    let Some((c, device)) = owned(&mut usb, index) else { return -ENODEV };
    match c.result(device, endpoint) {
        Ok(None) => {
            c.ring_again_if_stuck(device, endpoint);
            -EINPROGRESS
        }
        Ok(Some(n)) => n as i32,
        Err(xhci::Error::Stalled) => -EPIPE,
        Err(_) => -EIO,
    }
}
