//! A transfer of the Linux driver layer that does not end (#209). An endpoint runs one transfer at a time, so nothing
//! more is sent behind it.
//!
//! An OUT transfer that waits: say what the controller shows and ring the doorbell once more, which the controller
//! ignores if there is nothing to do. The transfer is not cancelled: a device may make one wait for long.
//!
//! An IN transfer waits for the device to have something, for as long as that takes. Only after a frame was sent (and
//! not one received since) is silence suspect: an adapter answers a frame in milliseconds. Then the doorbell is rung
//! again after a second, and after three seconds the endpoint is stopped and the same transfer queued again, once.
//! Each step says so, with the state the controller shows, so that a log tells which of them got the adapter going.

use super::*;
use core::sync::atomic::{AtomicU32, Ordering};

const CC_STOPPED: u8 = 26;
/// How many failed transfers are told about: a device may fail as often as it likes.
const SAID: u32 = 8;

/// How long after the frame that led to a restart another one may lead to the next.
pub(super) const AGAIN: u64 = 30 * cpu::TIMER_HZ;

static FAILED_SAID: AtomicU32 = AtomicU32::new(0);

/// A transfer ended with an error (a stall is how a device says no and is not told).
pub(super) fn say_failed(port: usize, address: u8, code: u8) {
    // a plain load first: the counter does not run on once enough was said
    if code != CC_STALL
        && FAILED_SAID.load(Ordering::Relaxed) < SAID
        && FAILED_SAID.fetch_add(1, Ordering::Relaxed) < SAID
    {
        println!("usb: port {port}: endpoint {address:#x} failed with completion code {code}");
    }
}

/// Does the controller run this endpoint as bulk IN? The type is in the endpoint context (xHCI 6.2.3). An interrupt IN
/// endpoint (link status) is no part of the watch: it neither answers a frame nor is it silent.
pub(super) fn is_bulk_in(d: &Device, context_size: usize, index: usize) -> bool {
    d.output.read32(index * context_size + 4) >> 3 & 7 == 6
}

impl Controller {
    /// Call while the transfer on `address` is pending.
    pub fn ring_again_if_stuck(&mut self, device: usize, address: u8) {
        let index = dci(address);
        let (context_size, doorbells) = (self.context_size, self.doorbells);
        let Some(d) = self.devices.get_mut(device) else { return };
        let (slot, port, last_out, step) = (d.slot, d.port, d.last_out, d.out_step);
        let state = d.output.read32(index * context_size) & 7;
        let dequeue = d.output.read32(index * context_size + 8) as u64
            | (d.output.read32(index * context_size + 12) as u64) << 32;
        let bulk_in = is_bulk_in(d, context_size, index);
        let e = &mut d.endpoints[index];
        let now = cpu::ticks();
        let age = now.saturating_sub(e.since);
        if !e.busy || age < cpu::TIMER_HZ {
            return;
        }
        let input = address & 0x80 != 0;
        // an IN transfer is silent only if something was sent that the device should have answered
        let waited = if input { age.min(now.saturating_sub(last_out)) } else { age };
        if input && (!bulk_in || last_out == 0 || waited < cpu::TIMER_HZ) {
            return;
        }
        let (trb, next) = (e.data_trb, e.ring.as_ref().map_or(0, Ring::head));
        // for an IN transfer the steps count from the first unanswered frame, not per queued transfer: once each until
        // the device answers or `AGAIN` is over
        let (rung, restarted) = if input { (step >= 1, step >= 2) } else { (e.rung_again, true) };
        if !rung {
            if input {
                d.out_step = 1;
            } else {
                e.rung_again = true;
            }
            println!(
                "usb: port {port}: endpoint {address:#x} has {} for {age} ticks (state {state}, transfer {trb:#x}, \
                 next {next:#x}, controller dequeue {dequeue:#x})",
                if input { "received nothing" } else { "not sent" }
            );
            write32(doorbells + 4 * slot as usize, index as u32);
        } else if input && !restarted && waited >= 3 * cpu::TIMER_HZ {
            d.out_step = 2;
            println!("usb: port {port}: endpoint {address:#x} still silent after {waited} ticks, restarting it");
            self.restart_transfer(device, index);
        }
    }

    /// Stops the endpoint and queues its pending transfer again from the TRB that holds it.
    fn restart_transfer(&mut self, device: usize, index: usize) {
        let d = &self.devices[device];
        let (slot, trb) = (d.slot, d.endpoints[index].data_trb);
        let ids = (index as u32) << 16 | (slot as u32) << 24;
        let Some(ring) = d.endpoints[index].ring.as_ref() else { return };
        let at = trb.wrapping_sub(ring.page.phys()) as usize;
        if at >= RING_TRBS * 16 {
            return;
        }
        let head = trb | (ring.page.read32(at + 12) & 1) as u64;
        if self.command(0, STOP_ENDPOINT << 10 | ids).is_err() {
            return;
        }
        self.handle_events();
        let e = &mut self.devices[device].endpoints[index];
        // the stop ends the transfer with an event of its own, unless it ended before: then it stays ended
        if !e.busy && e.code != CC_STOPPED {
            return;
        }
        e.busy = true;
        e.code = 0;
        if self.command(head, SET_DEQUEUE << 10 | ids).is_ok() {
            write32(self.doorbells + 4 * slot as usize, index as u32);
        }
    }
}
