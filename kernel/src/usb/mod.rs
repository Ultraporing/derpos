//! USB: xHCI host controller (xhci.rs) with keyboard, mouse and mass storage
//! drivers.
//! Transfers sleep on the controller's interrupt; keyboards and mice are read when somebody looks for input,
//! and that interrupt wakes a halted CPU for it. Hubs (also behind hubs) are probed when plugged in; hot plug is looked for on the root ports only.

mod ether;
pub mod hid;
#[cfg(feature = "linux-drivers")]
pub mod lx;
pub use ether::Card as EthernetCard;
mod keyboard;
mod mouse;
mod storage;
mod xhci;

use crate::gui::mouse::Event;
use crate::sync::Mutex;
use crate::{block, cpu, input, pci, println};
use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec::Vec;
#[cfg(feature = "linux-drivers")]
use core::sync::atomic::{AtomicBool, Ordering};
use keyboard::Keyboard;
use mouse::Mouse;
use xhci::Controller;

struct Usb {
    controllers: Vec<Controller>,
    keyboards: Vec<Keyboard>,
    typed: VecDeque<input::KeyEvent>,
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
    let mut cards = Vec::new();
    {
        let mut usb = USB.lock();
        for f in functions {
            let Some(mut controller) = xhci::start(f) else { continue };
            let index = usb.controllers.len();
            // failed enumerations have left their entries here: a driver started on a reused one must stay
            controller.removed.clear();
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
                if let Some(card) = ether::start(&mut controller, index, device) {
                    cards.push(card);
                }
                controller.describe_new(device);
            }
            controller.fresh.clear();
            // devices that stopped answering while their drivers started
            for gone in core::mem::take(&mut controller.removed) {
                usb.keyboards.retain(|k| !k.is(index, gone));
                usb.mice.retain(|m| !m.is(index, gone));
            }
            usb.controllers.push(controller);
        }
    }
    for d in disks {
        block::register(Arc::new(d));
    }
    // the network takes its own lock first, then the USB lock: a card is handed over after the USB lock is let go
    for card in cards {
        crate::net::attach_usb(card);
    }
}

/// Reads the USB keyboards and mice and submits what they reported to the input layer. Returns the tick by which
/// it wants to be called again even without an interrupt: at once when it could not look (or a controller has no
/// interrupt), at a held key's next repeat, at the next hot plug look; `u64::MAX` without controllers.
pub fn poll_input() -> u64 {
    let now = cpu::ticks();
    // did a device of the Linux drivers come or go?
    #[cfg(feature = "linux-drivers")]
    let mut linux = false;
    let (keys, moves, disks, cards, due) = {
        // during a disk transfer the next tick is soon enough: waiting here would slow the transfer down
        let Some(mut usb) = USB.try_lock() else { return now + 1 };
        if usb.controllers.is_empty() {
            return u64::MAX;
        }
        let Usb { controllers, keyboards, typed, mice, moved } = &mut *usb;
        let mut disks = Vec::new();
        let mut cards = Vec::new();
        for (index, c) in controllers.iter_mut().enumerate() {
            c.poll_ports();
            // the class drivers of devices that were unplugged, before their entries are reused
            for gone in core::mem::take(&mut c.removed) {
                storage::unplugged(index, gone); // a volume mounted from a pulled stick is dropped
                block::changed(); // a pulled stick leaves the list of disks
                keyboards.retain(|k| !k.is(index, gone));
                mice.retain(|m| !m.is(index, gone));
            }
            #[cfg(feature = "linux-drivers")]
            {
                linux |= core::mem::take(&mut c.lx_lost);
            }
            for device in core::mem::take(&mut c.fresh) {
                // an entry that is new again has no driver of the old device: never two on one entry
                keyboards.retain(|k| !k.is(index, device));
                mice.retain(|m| !m.is(index, device));
                if let Some(k) = keyboard::start(c, index, device) {
                    keyboards.push(k);
                }
                if let Some(m) = mouse::start(c, index, device) {
                    mice.push(m);
                }
                if let Some(d) = storage::start(c, index, device) {
                    disks.push(d);
                }
                if let Some(card) = ether::start(c, index, device) {
                    cards.push(card);
                }
                c.describe_new(device);
                #[cfg(feature = "linux-drivers")]
                {
                    linux |= c.lx_peek(device).is_some();
                }
            }
        }
        for k in keyboards.iter_mut() {
            k.poll(&mut controllers[k.controller], typed);
        }
        for m in mice.iter_mut() {
            m.poll(&mut controllers[m.controller], moved);
        }
        let mut due = u64::MAX;
        for c in controllers.iter_mut() {
            let again = c.rearm();
            due = due.min(if c.interrupt_driven() && !again { c.next_look() } else { now + 1 });
        }
        for k in keyboards.iter() {
            due = due.min(k.next_repeat().unwrap_or(u64::MAX));
        }
        (core::mem::take(typed), core::mem::take(moved), disks, cards, due)
    };
    disks.into_iter().for_each(|d| block::register(Arc::new(d)));
    // a network adapter plugged in: the network asks DHCP, which takes seconds, so not on the input thread
    for card in cards {
        let _ = crate::task::spawn(move || crate::net::attach_usb(card));
    }
    #[cfg(feature = "linux-drivers")]
    if linux {
        linux_changed();
    }
    // the hooks run outside the lock
    keys.into_iter().for_each(|k| input::submit(input::Event::Key(k)));
    moves.into_iter().for_each(|m| input::submit(input::Event::Mouse(m)));
    due
}

/// Tells the network that the Linux drivers have devices to let go or to take: they ask for the USB lock themselves,
/// and loading and DHCP take seconds, so a task does it. Events that come while it waits to start share it.
#[cfg(feature = "linux-drivers")]
fn linux_changed() {
    static PENDING: AtomicBool = AtomicBool::new(false);
    if !PENDING.swap(true, Ordering::SeqCst) {
        let _ = crate::task::spawn(|| {
            PENDING.store(false, Ordering::SeqCst);
            crate::net::usb_changed();
        });
    }
}

/// Parsers of what devices send: a tablet's report descriptor, hostile hub descriptors, UAS status units.
pub fn selftest() -> bool {
    hid::selftest() && xhci::hub_selftest() && storage::selftest()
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
