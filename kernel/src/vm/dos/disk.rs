//! INT 13h for drive 0 (A:): the floppy given with `dos -a`, read only. Programs that read sectors themselves
//! (installers, copy checks) see the geometry of the standard floppy sizes. Everything else is "no such drive".

use super::{Dos, Host};
use crate::vm::Reg;

const OK: u8 = 0;
const BAD_COMMAND: u8 = 1;
const NOT_FOUND: u8 = 4;
const WRITE_PROTECTED: u8 = 3;
const NOT_READY: u8 = 0xAA;
const NO_CHANGE: u8 = 0;

/// (cylinders, heads, sectors per track, drive type for AH=08) of the standard floppy sizes.
fn geometry(sectors: u64) -> Option<(u16, u8, u8, u8)> {
    Some(match sectors {
        2880 => (80, 2, 18, 4),
        1440 => (80, 2, 9, 3),
        2400 => (80, 2, 15, 2),
        720 => (40, 2, 9, 1),
        640 => (40, 2, 8, 1),
        360 => (40, 1, 9, 1),
        320 => (40, 1, 8, 1),
        5760 => (80, 2, 36, 5),
        _ => return None,
    })
}

impl<H: Host> Dos<H> {
    fn disk_status(&mut self, code: u8) {
        self.set_ah(code);
        self.carry(code != OK);
        self.last_disk = code;
    }

    /// INT 13h.
    pub(super) fn disk_service(&mut self) {
        let drive = self.reg(Reg::Dx) as u8;
        let function = self.ah();
        if function == 0x01 {
            // status of the last operation
            let code = self.last_disk;
            self.set_ah(code);
            self.carry(code != OK);
            return;
        }
        let sectors = if drive == 0 { self.host.floppy_sectors() } else { 0 };
        let Some((cylinders, heads, track, kind)) = geometry(sectors) else {
            return self.disk_status(if function == 0 || drive >= 0x80 { NOT_READY } else { NOT_FOUND });
        };
        match function {
            0x00 | 0x04 | 0x0C | 0x0D | 0x10 | 0x11 | 0x14 => self.disk_status(OK),
            0x02 => {
                let (count, cx, head) = (self.al() as u64, self.reg(Reg::Cx), (self.reg(Reg::Dx) >> 8) as u8);
                let (cylinder, sector) = ((cx >> 8) | ((cx & 0xC0) << 2), (cx & 0x3F) as u8);
                if sector == 0 || sector > track || head >= heads || cylinder >= cylinders || count == 0 || count > 128
                {
                    return self.disk_status(NOT_FOUND);
                }
                let lba = (cylinder as u64 * heads as u64 + head as u64) * track as u64 + sector as u64 - 1;
                if lba + count > sectors {
                    return self.disk_status(NOT_FOUND);
                }
                let mut data = alloc::vec![0u8; count as usize * 512];
                if !self.host.read_floppy(lba, &mut data) {
                    return self.disk_status(NOT_READY);
                }
                let (es, bx) = (self.reg(Reg::Es), self.reg(Reg::Bx));
                match self.client(es, bx, data.len()) {
                    Some(target) => {
                        target.copy_from_slice(&data);
                        self.disk_status(OK);
                        self.set_al(count as u8);
                    }
                    None => self.disk_status(BAD_COMMAND),
                }
            }
            0x03 | 0x05 => self.disk_status(WRITE_PROTECTED),
            0x08 => {
                let last = cylinders - 1;
                self.put(Reg::Bx, kind as u16);
                self.put(Reg::Cx, (last & 0xFF) << 8 | ((last >> 2) & 0xC0) | track as u16);
                self.put(Reg::Dx, ((heads as u16 - 1) << 8) | 1);
                self.put(Reg::Ax, 0);
                self.carry(false);
                self.last_disk = OK;
            }
            0x15 => {
                self.put(Reg::Ax, 0x0100); // a floppy that signals changes
                self.carry(false);
                self.last_disk = OK;
            }
            0x16 => self.disk_status(NO_CHANGE),
            _ => self.disk_status(BAD_COMMAND),
        }
    }
}
