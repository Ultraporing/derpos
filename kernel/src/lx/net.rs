//! A network card run by a Linux driver. Every call into module code holds `super::CODE`.

use super::CODE;
use super::exports::RECEIVED;
use super::load::{Module, Symbols};
use crate::sync::Mutex;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

/// `-ENODEV`: what `lx_net_start` answers if no driver registered a device.
const NO_DEVICE: i32 = -19;

pub struct Card {
    pub mac: [u8; 6],
    run: extern "sysv64" fn(),
    send: extern "sysv64" fn(*const u8, usize) -> i32,
    link: extern "sysv64" fn() -> i32,
}

/// The entry points of the loaded modules.
#[derive(Clone, Copy)]
struct Entry {
    start: extern "sysv64" fn(*mut u8) -> i32,
    scan: extern "sysv64" fn(),
    run: extern "sysv64" fn(),
    send: extern "sysv64" fn(*const u8, usize) -> i32,
    link: extern "sysv64" fn() -> i32,
}

static ENTRY: Mutex<Option<Entry>> = Mutex::new(None);

/// A driver registered a network device (the layer runs one, the first).
static DEVICE: AtomicBool = AtomicBool::new(false);

pub use super::exports::claimed;

/// Is there a device for a Linux driver already (in use, or one that did not open)?
pub fn has_device() -> bool {
    DEVICE.load(Ordering::Relaxed)
}

/// Loads the modules once. Later calls find them there (USB adapters appear only after the USB controllers
/// are up, so the network looks twice).
fn entry() -> Result<Entry, &'static str> {
    let mut slot = ENTRY.lock();
    if let Some(entry) = *slot {
        return Ok(entry);
    }
    let mut symbols = Symbols::new();
    let emulation = Module::load(include_bytes!(concat!(env!("OUT_DIR"), "/emul.ko")), &mut symbols)?;
    // the drivers of the image, then those of the boot volume that the owner's key signed; of both only those for
    // hardware that is here (`disk`)
    let mut modules: Vec<(&str, &[u8])> = super::disk::builtin();
    let from_disk = super::disk::verified();
    for (name, file) in &from_disk {
        crate::println!("drivers: {name} from the boot volume");
        modules.push((name, file));
    }
    {
        let _code = CODE.lock();
        for (name, file) in modules {
            // one driver that fails must not take the network away from the cards of the others
            if let Err(e) = add(file, &symbols) {
                crate::println!("drivers: {name}: {e}, left out");
            }
        }
    }
    core::mem::forget(emulation);
    let address = |name: &str| symbols.get(name).map(|&a| a as usize).ok_or("the emulation layer is incomplete");
    // SAFETY: lx/derp.h declares these functions with these signatures
    let entry = unsafe {
        Entry {
            start: core::mem::transmute::<usize, extern "sysv64" fn(*mut u8) -> i32>(address("lx_net_start")?),
            scan: core::mem::transmute::<usize, extern "sysv64" fn()>(address("lx_usb_scan")?),
            run: core::mem::transmute::<usize, extern "sysv64" fn()>(address("lx_run")?),
            send: core::mem::transmute::<usize, extern "sysv64" fn(*const u8, usize) -> i32>(address("lx_net_send")?),
            link: core::mem::transmute::<usize, extern "sysv64" fn() -> i32>(address("lx_net_link")?),
        }
    };
    *slot = Some(entry);
    Ok(entry)
}

/// Loads one driver and lets it register; `CODE` is held.
fn add(file: &[u8], emulation: &Symbols) -> Result<(), &'static str> {
    // each driver against the emulation layer only: they share names such as init_module
    let driver = Module::load(file, &mut emulation.clone())?;
    // SAFETY: the module is part of the signed kernel image or of a set the owner's key signed, and `init_module`
    // takes nothing
    let result = unsafe { driver.run("init_module") };
    // a driver's code and data stay for good: it may have found no device, and one that failed half way may have
    // left pointers to itself in the emulation layer
    core::mem::forget(driver);
    match result? {
        0 => Ok(()),
        _ => Err("did not start"),
    }
}

fn load() -> Result<Card, &'static str> {
    let entry = entry()?;
    let mut card = Card { mac: [0; 6], run: entry.run, send: entry.send, link: entry.link };
    let code = CODE.lock();
    // devices that appeared since the modules were loaded (USB adapters)
    (entry.scan)();
    let started = (entry.start)(card.mac.as_mut_ptr());
    DEVICE.fetch_or(started != NO_DEVICE, Ordering::Relaxed);
    if started != 0 {
        return Err("no card for the driver");
    }
    drop(code);
    // the driver finds the link in work it queued
    let end = crate::cpu::Deadline::after_ms(3000);
    while !card.link_up() && !end.expired() {
        core::hint::spin_loop();
    }
    Ok(card)
}

pub fn start() -> Option<Card> {
    match load() {
        Ok(card) => Some(card),
        Err(e) => {
            crate::println!("Linux network driver: {e}");
            None
        }
    }
}

impl Card {
    pub fn link_up(&self) -> bool {
        let _code = CODE.lock();
        (self.run)();
        (self.link)() != 0
    }

    pub fn send(&mut self, frame: &[u8]) -> bool {
        let _code = CODE.lock();
        (self.run)();
        (self.send)(frame.as_ptr(), frame.len()) != 0
    }

    pub fn receive(&mut self) -> Option<Vec<u8>> {
        let _code = CODE.lock();
        (self.run)();
        RECEIVED.lock().pop_front()
    }
}
