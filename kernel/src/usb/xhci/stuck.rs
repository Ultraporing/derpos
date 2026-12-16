//! An OUT transfer of the Linux driver layer that does not end (#209). A device takes what is sent to it at once, so
//! one that is pending for seconds will not end by itself, and the driver waits for it: an endpoint runs one transfer
//! at a time, so nothing more is sent. Say what the controller shows, ring the doorbell again, then give it up.

use super::*;

const SECOND: u64 = cpu::TIMER_HZ;
const RING_AGAIN_AFTER: u64 = SECOND;
const GIVE_UP_AFTER: u64 = 5 * SECOND;

impl Controller {
    /// Call while the transfer on `address` is pending. True once it was given up: the caller reports an error.
    pub fn abandon_stuck_out(&mut self, device: usize, address: u8) -> bool {
        // IN transfers wait for the device to have something, for as long as that takes
        if address & 0x80 != 0 {
            return false;
        }
        let index = dci(address);
        let (context_size, doorbells) = (self.context_size, self.doorbells);
        let Some(d) = self.devices.get_mut(device) else { return false };
        let (slot, port) = (d.slot, d.port);
        let state = d.output.read32(index * context_size) & 7;
        let e = &mut d.endpoints[index];
        let age = cpu::ticks().saturating_sub(e.since);
        if !e.busy || age < RING_AGAIN_AFTER {
            return false;
        }
        let (trb, next) = (e.data_trb, e.ring.as_ref().map_or(0, Ring::head));
        if !e.rung_again {
            e.rung_again = true;
            println!(
                "usb: port {port}: endpoint {address:#x} has not sent for {age} ticks (state {state}, transfer {trb:#x}, \
                 next {next:#x})"
            );
            write32(doorbells + 4 * slot as usize, index as u32);
            return false;
        }
        if age < GIVE_UP_AFTER {
            return false;
        }
        let ids = (index as u32) << 16 | (slot as u32) << 24;
        // a halted endpoint is reset, a running one stopped: then the transfer can be skipped
        let stop = if state == 2 { RESET_ENDPOINT } else { STOP_ENDPOINT };
        // one stopped before whose transfer could not be skipped then needs no stopping again
        let stopped = state == 3 || self.command(0, stop << 10 | ids).is_ok();
        // where the controller stood: written to the context when the endpoint stops
        let output = &self.devices[device].output;
        let at = index * context_size + 8;
        let dequeue = output.read32(at) as u64 | (output.read32(at + 4) as u64) << 32;
        println!("usb: port {port}: endpoint {address:#x} given up (stopped: {stopped}, dequeue {dequeue:#x})");
        let skipped = stopped && self.command(next, SET_DEQUEUE << 10 | ids).is_ok();
        let e = &mut self.devices[device].endpoints[index];
        // one that could not be stopped keeps its transfer (its buffer must not be used again) and is tried again later
        if skipped {
            (e.busy, e.submitted) = (false, false);
        } else {
            e.since = cpu::ticks();
        }
        skipped
    }
}
