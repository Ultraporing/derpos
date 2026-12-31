//! A network card run by a Linux driver. Every call into module code goes through `Layer::code`.

use super::exports::{NET_DEVICES, RECEIVED};
use super::load::{Module, Symbols};
use super::threads::Layer;
use crate::sync::Mutex;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

pub struct Card {
    pub mac: [u8; 6],
    /// The layer's place of the device, and its serial number there: another one once the device is gone.
    device: u32,
    serial: u32,
    layer: Layer,
    current: extern "sysv64" fn(u32) -> u32,
    run: extern "sysv64" fn(),
    send: extern "sysv64" fn(u32, *const u8, usize) -> i32,
    link: extern "sysv64" fn(u32) -> i32,
}

/// The entry points of the loaded modules.
#[derive(Clone, Copy)]
struct Entry {
    layer: Layer,
    count: extern "sysv64" fn() -> i32,
    serial: extern "sysv64" fn(u32) -> u32,
    open: extern "sysv64" fn(u32, *mut u8) -> i32,
    scan: extern "sysv64" fn(),
    run: extern "sysv64" fn(),
    send: extern "sysv64" fn(u32, *const u8, usize) -> i32,
    link: extern "sysv64" fn(u32) -> i32,
}

/// What the first call keeps for later ones.
struct Loaded {
    entry: Entry,
    /// The emulation layer's, to load more drivers against.
    symbols: Symbols,
    /// The modules of the boot volume that run.
    signed: Vec<alloc::string::String>,
}

static ENTRY: Mutex<Option<Loaded>> = Mutex::new(None);

/// For each place the serial number of the device that was opened or tried there: another one is new.
static TRIED: [AtomicU32; NET_DEVICES] = [const { AtomicU32::new(0) }; NET_DEVICES];

pub use super::exports::claimed;

/// Loads the modules once. A later call adds the drivers of the boot volume for hardware that appeared since (USB
/// devices are there only after the USB controllers are up, so the network looks twice).
fn entry() -> Result<Entry, &'static str> {
    let mut slot = ENTRY.lock();
    if let Some(loaded) = slot.as_mut() {
        add_signed(loaded.entry.layer, &loaded.symbols, &mut loaded.signed);
        return Ok(loaded.entry);
    }
    let mut symbols = Symbols::new();
    let emulation = Module::load(include_bytes!(concat!(env!("OUT_DIR"), "/emul.ko")), &mut symbols)?;
    // the drivers of the image, then those of the boot volume that the owner's key signed; of both only those for
    // hardware that is here (`disk`)
    let layer = Layer::of(&symbols)?;
    {
        let _code = layer.code();
        for (name, file) in super::disk::builtin() {
            add_named(name, file, &symbols);
        }
    }
    let mut signed = Vec::new();
    add_signed(layer, &symbols, &mut signed);
    core::mem::forget(emulation);
    let address = |name: &str| symbols.get(name).map(|&a| a as usize).ok_or("the emulation layer is incomplete");
    // SAFETY: lx/derp.h declares these functions with these signatures
    let entry = unsafe {
        Entry {
            layer,
            count: core::mem::transmute::<usize, extern "sysv64" fn() -> i32>(address("lx_net_count")?),
            serial: core::mem::transmute::<usize, extern "sysv64" fn(u32) -> u32>(address("lx_net_serial")?),
            open: core::mem::transmute::<usize, extern "sysv64" fn(u32, *mut u8) -> i32>(address("lx_net_open")?),
            scan: core::mem::transmute::<usize, extern "sysv64" fn()>(address("lx_usb_scan")?),
            run: core::mem::transmute::<usize, extern "sysv64" fn()>(address("lx_run")?),
            send: core::mem::transmute::<usize, extern "sysv64" fn(u32, *const u8, usize) -> i32>(address(
                "lx_net_xmit",
            )?),
            link: core::mem::transmute::<usize, extern "sysv64" fn(u32) -> i32>(address("lx_net_carrier")?),
        }
    };
    *slot = Some(Loaded { entry, symbols, signed });
    Ok(entry)
}

/// The drivers of the boot volume that serve a device here and are not in `loaded` yet.
fn add_signed(layer: Layer, symbols: &Symbols, loaded: &mut Vec<alloc::string::String>) {
    let found = super::disk::verified(loaded);
    let _code = layer.code();
    for (name, file) in found {
        crate::println!("drivers: {name} from the boot volume");
        add_named(&name, &file, symbols);
        // also one that failed: it may have left pointers to itself behind, never load it twice
        loaded.push(name);
    }
}

/// One driver that fails must not take the network away from the cards of the others; the turn of `code` is held.
fn add_named(name: &str, file: &[u8], symbols: &Symbols) {
    if let Err(e) = add(file, symbols) {
        crate::println!("drivers: {name}: {e}, left out");
    }
}

/// Loads one driver and lets it register; the turn of `code` is held.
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

fn load() -> Result<Vec<Card>, &'static str> {
    let entry = entry()?;
    let mut cards = Vec::new();
    {
        let _code = entry.layer.code();
        // devices that appeared since the modules were loaded (USB adapters)
        (entry.scan)();
        let count = ((entry.count)().max(0) as usize).min(NET_DEVICES);
        for (place, tried) in TRIED.iter().enumerate().take(count) {
            let device = place as u32;
            let serial = (entry.serial)(device);
            if serial == 0 || tried.swap(serial, Ordering::Relaxed) == serial {
                continue;
            }
            // nothing of the device that had the place before
            RECEIVED.lock()[place].clear();
            let current = entry.serial;
            let mut card = Card {
                mac: [0; 6],
                device,
                serial,
                layer: entry.layer,
                current,
                run: entry.run,
                send: entry.send,
                link: entry.link,
            };
            match (entry.open)(device, card.mac.as_mut_ptr()) {
                0 => cards.push(card),
                e => crate::println!("Linux network driver: device {device} did not open ({e})"),
            }
        }
    }
    // the drivers find the link in work they queued: wait until one of the cards has it
    if !cards.is_empty() {
        let end = crate::cpu::Deadline::after_ms(3000);
        while !cards.iter().any(Card::link_up) && !end.expired() {
            crate::task::sleep(1); // the drivers' threads work meanwhile
        }
    }
    Ok(cards)
}

/// The cards of the Linux drivers that are new since the last call, in the order their drivers registered them.
pub fn start() -> Vec<Card> {
    load().unwrap_or_else(|e| {
        crate::println!("Linux network driver: {e}");
        Vec::new()
    })
}

impl Card {
    /// Is the device still there? the turn of `code` is held.
    fn here(&self) -> bool {
        (self.current)(self.device) == self.serial
    }

    /// The device was unplugged; this card stays dead.
    pub fn gone(&self) -> bool {
        let _code = self.layer.code();
        !self.here()
    }

    pub fn link_up(&self) -> bool {
        let _code = self.layer.code();
        (self.run)();
        self.here() && (self.link)(self.device) != 0
    }

    pub fn send(&mut self, frame: &[u8]) -> bool {
        let _code = self.layer.code();
        (self.run)();
        self.here() && (self.send)(self.device, frame.as_ptr(), frame.len()) != 0
    }

    pub fn receive(&mut self) -> Option<Vec<u8>> {
        let _code = self.layer.code();
        (self.run)();
        if !self.here() {
            return None;
        }
        RECEIVED.lock()[self.device as usize].pop_front()
    }
}
