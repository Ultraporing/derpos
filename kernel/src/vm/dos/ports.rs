//! The I/O ports of a PC that DOS programs touch, as far as they are answered: the VGA status register (the vertical
//! retrace bit toggles, so that programs waiting for it go on), the rest reads as 0xFF and writes are dropped.
//! The guest cannot reach a real port: every port leaves the guest and ends here.

use super::{Dos, Host};

impl<H: Host> Dos<H> {
    pub(super) fn port_in(&mut self, port: u16) -> u32 {
        match port {
            0x3DA => {
                self.retrace = self.retrace.wrapping_add(1);
                // bit 3 vertical retrace, bit 0 display disabled: some of each
                if self.retrace & 4 != 0 { 9 } else { 0 }
            }
            0x61 => 0,
            _ => 0xFF,
        }
    }

    pub(super) fn port_out(&mut self, _port: u16, _value: u32, _bytes: u8) {}
}
