//! An OUT transfer of the Linux driver layer that does not end (#209). An endpoint runs one transfer at a time, so
//! nothing more is sent behind it. Say what the controller shows and ring the doorbell once more, which the
//! controller ignores if there is nothing to do. The transfer is not cancelled: a device may make one wait for long.

use super::*;

impl Controller {
    /// Call while the transfer on `address` is pending.
    pub fn ring_again_if_stuck(&mut self, device: usize, address: u8) {
        // IN transfers wait for the device to have something, for as long as that takes
        if address & 0x80 != 0 {
            return;
        }
        let index = dci(address);
        let (context_size, doorbells) = (self.context_size, self.doorbells);
        let Some(d) = self.devices.get_mut(device) else { return };
        let (slot, port) = (d.slot, d.port);
        let state = d.output.read32(index * context_size) & 7;
        let e = &mut d.endpoints[index];
        let age = cpu::ticks().saturating_sub(e.since);
        if !e.busy || e.rung_again || age < cpu::TIMER_HZ {
            return;
        }
        e.rung_again = true;
        let (trb, next) = (e.data_trb, e.ring.as_ref().map_or(0, Ring::head));
        println!(
            "usb: port {port}: endpoint {address:#x} has not sent for {age} ticks (state {state}, transfer {trb:#x}, \
             next {next:#x})"
        );
        write32(doorbells + 4 * slot as usize, index as u32);
    }
}
