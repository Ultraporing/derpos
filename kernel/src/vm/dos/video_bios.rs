//! The INT 10h functions that tell a program which card it has (VGA): games ask before they set a graphics mode.

use super::{Dos, Host};
use crate::vm::Reg;

impl<H: Host> Dos<H> {
    /// True if `ah` was one of these.
    pub(super) fn video_info(&mut self, ah: u8) -> bool {
        match ah {
            // cursor shape: kept where the BIOS keeps it
            0x01 => {
                let shape = self.reg(Reg::Cx);
                if let Some(word) = self.guest(0x40, 0x60, 2) {
                    word.copy_from_slice(&shape.to_le_bytes());
                }
            }
            0x0B => {
                let bx = self.reg(Reg::Bx);
                self.cga_colours(bx);
            }
            // font information: 16 scan lines a character, 25 rows
            0x11 if self.al() == 0x30 => {
                self.put(Reg::Cx, 16);
                self.put(Reg::Dx, self.reg(Reg::Dx) & 0xFF00 | 24);
            }
            // alternate select: BL=10h is the EGA's "how much memory, which monitor"
            0x12 => {
                if self.reg(Reg::Bx) as u8 == 0x10 {
                    self.put(Reg::Bx, 0x0003); // colour monitor, 256 KiB
                    self.put(Reg::Cx, 0x0009);
                } else {
                    self.set_al(0x12); // supported
                }
            }
            // display combination code: a VGA with a colour monitor
            0x1A if self.al() == 0 => {
                self.set_al(0x1A);
                self.put(Reg::Bx, 0x0008);
            }
            _ => return false,
        }
        true
    }
}
