//! Taking a new device: UAS where it has that setting and it works, else Bulk-Only; then what the disk is.

use super::transport::Transport;
use super::{BOUNCE, Disk, PLUGGED, Shared, Stick, bot, uas};
use crate::dma::Dma;
use crate::println;
use crate::sync::Mutex;
use crate::usb::delay_ms;
use crate::usb::xhci::{self, Controller};
use alloc::sync::Arc;
use core::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};

/// Takes the device if it is a SCSI disk on UAS or Bulk-Only.
pub fn start(c: &mut Controller, controller: usize, device: usize) -> Option<Disk> {
    if c.devices[device].dead {
        return None;
    }
    let shared =
        Arc::new(Shared { sectors: AtomicU64::new(0), block: AtomicUsize::new(512), epoch: AtomicU32::new(0) });
    let make = |c: &Controller, transport| {
        Some(Stick {
            controller,
            device,
            generation: c.devices[device].generation,
            transport,
            block: 512,
            shared: shared.clone(),
            sense: [0; 3],
            removable: false,
            absent: false,
            pending: false,
            strikes: 0,
            cooling: None,
            got: 0,
            lost: false,
            io: Dma::new(4096)?,
            bounce: Dma::aligned(BOUNCE, BOUNCE)?,
        })
    };
    // UAS counts only once the whole identification worked over it; else the device is taken as Bulk-Only
    let mut found = None;
    if let Some(mut uas) = uas::Uas::find(c, device) {
        match uas.start(c, device) {
            Ok(()) => {
                let mut s = make(c, Transport::Uas(uas))?;
                let what = identify(c, &mut s);
                match (&mut s.transport, what) {
                    (Transport::Uas(uas), Some(what)) => {
                        uas.accept();
                        found = Some((s, what));
                    }
                    _ => {
                        if let Transport::Uas(uas) = s.transport {
                            uas.shutdown(c, device);
                        }
                        println!("usb-storage: no usable answer over UAS");
                    }
                }
            }
            Err(e) => {
                println!("usb-storage: UAS: {e}");
                uas.shutdown(c, device);
            }
        }
    }
    let (mut s, (sectors, block)) = match found {
        Some(found) => found,
        None => {
            if c.devices[device].dead {
                return None;
            }
            let (interface, bulk) = bot::find(xhci::interfaces(&c.devices[device].config))?;
            if c.configure(device, &interface).is_err() {
                println!("usb-storage: configuration failed");
                return None;
            }
            let mut s = make(c, Transport::Bulk(bulk))?;
            let what = identify(c, &mut s)?;
            (s, what)
        }
    };
    // the UNIT ATTENTIONs of the start are not a change of the medium
    s.pending = false;
    s.block = block as usize;
    shared.block.store(block as usize, Ordering::SeqCst);
    shared.sectors.store(sectors, Ordering::SeqCst);
    let removable = s.removable;
    let queue = match &s.transport {
        Transport::Uas(u) => Some((u.depth(), u.high_speed())),
        Transport::Bulk(_) => None,
    };
    PLUGGED.lock().push((controller, device, shared.clone()));
    c.devices[device].drivers.push("usb-storage");
    let how = match queue {
        Some((depth, false)) => alloc::format!(", UAS with streams, {depth} commands in flight"),
        Some((depth, true)) => alloc::format!(", UAS at high speed, {depth} commands in flight"),
        None => alloc::string::String::new(),
    };
    println!("usb-storage: {} MiB, {block} byte blocks{how}", sectors * block as u64 >> 20);
    Some(Disk { stick: Mutex::new(s), shared, removable, queued: queue.is_some() })
}

/// Is it a disk, and what is in it?
fn identify(c: &mut Controller, s: &mut Stick) -> Option<(u64, u32)> {
    if !s.inquiry(c) {
        println!("usb-storage: not a disk");
        return None;
    }
    medium(c, s)
}

/// (sectors, bytes per block) of the medium; (0, 512) for a drive without one.
fn medium(c: &mut Controller, s: &mut Stick) -> Option<(u64, u32)> {
    let mut ready = false;
    for _ in 0..20 {
        // the first answers are often UNIT ATTENTION
        ready = s.scsi(c, &[0; 6], 0, 0, false) == Ok(true);
        if ready || c.devices[s.device].dead {
            break;
        }
        // a drive without a medium stays a (removable) drive: a disc put in later is found by `look`
        if s.sense[..2] == [2, 0x3A] {
            break;
        }
        delay_ms(100);
    }
    if ready {
        let Some((sectors, block)) = s.capacity(c) else {
            println!("usb-storage: READ CAPACITY failed");
            return None;
        };
        if block != 512 && block != 2048 {
            println!("usb-storage: {block} byte blocks are not supported (512 and 2048 only)");
            return None;
        }
        Some((sectors, block))
    } else if s.removable && s.sense[..2] == [2, 0x3A] {
        s.absent = true;
        println!("usb-storage: no medium in the drive");
        Some((0, 512))
    } else {
        println!("usb-storage: medium not ready");
        None
    }
}
