//! An AHCI SATA controller with one disk per port, each a copy-on-write overlay (`overlay.rs`): what firmware and
//! systems without virtio drivers know (docs/guest.md). Command lists, FIS and PRD tables lie in guest memory and are
//! hostile: every address, length and count is checked and the work per call is bounded. Uses nothing of the kernel, so
//! `derptool` tests it.

use super::ata::{self, Command};
use super::guestmem::Mem;
use super::overlay::{Backing, Overlay, SECTOR};
use super::queue::{get, put};
use alloc::vec::Vec;

/// Size of the register block (BAR 5); six ports end at 0x400.
pub const BAR_SIZE: u32 = 0x1000;
/// Ports the controller can have.
pub const PORTS_MAX: usize = 6;
/// Bytes moved in one call before the guest gets its turn again (one command may exceed it, up to 32 MiB).
const BUDGET: usize = 8 << 20;
/// Bytes copied between the overlay and guest memory at once.
const BOUNCE: usize = 64 << 10;

/// 32 command slots, 6 Gbit/s, AHCI only, 64 bit addresses; the number of ports is added.
const CAPABILITIES: u32 = 31 << 8 | 1 << 18 | 3 << 20 | 1 << 31;
const AE: u32 = 1 << 31;
const IE: u32 = 1 << 1;
const HOST_RESET: u32 = 1;
const ST: u32 = 1;
const SUD_POD: u32 = 6;
const FRE: u32 = 1 << 4;
const FR: u32 = 1 << 14;
const CR: u32 = 1 << 15;
/// Interrupt status of a port: D2H register FIS, PIO setup FIS, task file error, host bus fatal error.
const DHRS: u32 = 1;
const PSS: u32 = 1 << 1;
const HBFS: u32 = 1 << 29;
const TFES: u32 = 1 << 30;
const READY: u32 = 0x50;
const BUSY: u32 = 0x80;
const FAILED: u32 = 0x51;
const SIGNATURE: u32 = 0x101;

#[derive(Default)]
struct Port {
    clb: u64,
    fb: u64,
    is: u32,
    ie: u32,
    cmd: u32,
    tfd: u32,
    sctl: u32,
    serr: u32,
    ci: u32,
    /// The slot to look at first.
    next: u32,
    /// After an error nothing runs until the driver has stopped the port.
    halted: bool,
}

impl Port {
    fn reset(&mut self) {
        *self = Port { tfd: READY, ..Port::default() };
    }

    /// Writes a register FIS from the device into the received FIS area.
    fn answer(&mut self, ram: Mem, error: u8) {
        let mut fis = [0u8; 20];
        (fis[0], fis[1], fis[2], fis[3]) = (0x34, 0x40, self.tfd as u8, error);
        (fis[4], fis[12]) = (1, 1); // the signature of a disk, which also serves after a command
        self.post(ram, 0x40, &fis);
    }

    fn post(&self, ram: Mem, offset: u64, fis: &[u8]) {
        if self.cmd & FRE != 0
            && let Some(at) = self.fb.checked_add(offset).and_then(|a| usize::try_from(a).ok())
        {
            put(ram, at, fis);
        }
    }

    fn fail(&mut self, ram: Mem, error: u8, status: u32) {
        self.tfd = FAILED | u32::from(error) << 8;
        self.answer(ram, error);
        self.is |= status | DHRS;
        self.halted = true;
    }
}

pub struct Ahci {
    disks: Vec<(Port, Overlay)>,
    ghc: u32,
    /// The port to serve first.
    turn: usize,
    bounce: Vec<u8>,
}

/// The data buffers of a command: the PRD table, walked once.
struct Buffers {
    table: u64,
    entries: u32,
    index: u32,
    at: usize,
    left: usize,
}

impl Buffers {
    /// The next piece of guest memory of at most `most` bytes; `None` if the table has no more or names memory that
    /// is not there.
    fn piece(&mut self, ram: Mem, most: usize) -> Option<(usize, usize)> {
        while self.left == 0 {
            if self.index >= self.entries {
                return None;
            }
            let entry = region(ram, self.table.checked_add(u64::from(self.index) * 16)?, 16)?;
            let address = u64::from_le_bytes(get(ram, entry));
            let length = (u32::from_le_bytes(get(ram, entry + 12)) & 0x3F_FFFF) as usize + 1;
            (self.at, self.left, self.index) = (region(ram, address, length)?, length, self.index + 1);
        }
        let (at, length) = (self.at, self.left.min(most));
        (self.at, self.left) = (at + length, self.left - length);
        Some((at, length))
    }

    /// Copies `data` into the buffers.
    fn fill(&mut self, ram: Mem, data: &[u8]) -> bool {
        let mut done = 0;
        while done < data.len() {
            let Some((at, length)) = self.piece(ram, data.len() - done) else { return false };
            ram.write(at, &data[done..done + length]);
            done += length;
        }
        true
    }

    /// Fills `data` from the buffers.
    fn drain(&mut self, ram: Mem, data: &mut [u8]) -> bool {
        let mut done = 0;
        while done < data.len() {
            let Some((at, length)) = self.piece(ram, data.len() - done) else { return false };
            ram.read(at, &mut data[done..done + length]);
            done += length;
        }
        true
    }
}

/// `length` bytes of guest memory at `address`, if they are all there: where they start in `ram`.
fn region(ram: Mem, address: u64, length: usize) -> Option<usize> {
    let at = usize::try_from(address).ok()?;
    (at.checked_add(length)? <= ram.len()).then_some(at)
}

impl Ahci {
    /// At most `PORTS_MAX` disks; more are not shown.
    pub fn new(overlays: Vec<Overlay>) -> Ahci {
        let disks = overlays.into_iter().take(PORTS_MAX);
        let disks = disks.map(|o| (Port { tfd: READY, ..Port::default() }, o)).collect();
        Ahci { disks, ghc: AE, turn: 0, bounce: Vec::new() }
    }

    /// The controller as at power on; the disks keep what was written to them.
    pub fn reset(&mut self) {
        (self.ghc, self.turn) = (AE, 0);
        self.disks.iter_mut().for_each(|(p, _)| p.reset());
    }

    fn pending(&self) -> u32 {
        let ports = self.disks.iter().enumerate();
        ports.fold(0, |bits, (i, (p, _))| bits | u32::from(p.is & p.ie != 0) << i)
    }

    /// The level of the interrupt line.
    pub fn line(&self) -> bool {
        self.ghc & IE != 0 && self.pending() != 0
    }

    /// A 32 bit register at `offset` (a multiple of 4) of BAR 5.
    pub fn read(&self, offset: u16) -> u32 {
        let count = self.disks.len() as u32;
        match offset {
            0x00 => CAPABILITIES | count.saturating_sub(1),
            0x04 => self.ghc,
            0x08 => self.pending(),
            0x0C => (1 << count) - 1,
            0x10 => 0x0001_0301, // version 1.3.1
            0x100.. => {
                let Some((p, _)) = self.disks.get(usize::from(offset - 0x100) / 0x80) else { return 0 };
                match offset % 0x80 {
                    0x00 => p.clb as u32,
                    0x04 => (p.clb >> 32) as u32,
                    0x08 => p.fb as u32,
                    0x0C => (p.fb >> 32) as u32,
                    0x10 => p.is,
                    0x14 => p.ie,
                    0x18 => {
                        let running = if p.cmd & ST != 0 { CR } else { 0 };
                        p.cmd | running | if p.cmd & FRE != 0 { FR } else { 0 } | (p.next & 31) << 8
                    }
                    0x20 => p.tfd,
                    0x24 => SIGNATURE,
                    0x28 => 0x123, // a device, 3 Gbit/s, active
                    0x2C => p.sctl,
                    0x30 => p.serr,
                    0x38 => p.ci,
                    _ => 0,
                }
            }
            _ => 0,
        }
    }

    pub fn write(&mut self, offset: u16, value: u32, ram: Mem) {
        match offset {
            0x04 if value & HOST_RESET != 0 => {
                self.ghc = AE;
                self.disks.iter_mut().for_each(|(p, _)| p.reset());
            }
            0x04 => self.ghc = AE | value & IE,
            0x100.. => {
                let Some((p, _)) = self.disks.get_mut(usize::from(offset - 0x100) / 0x80) else { return };
                match offset % 0x80 {
                    0x00 => p.clb = p.clb & !0xFFFF_FFFF | u64::from(value & !0x3FF),
                    0x04 => p.clb = p.clb & 0xFFFF_FFFF | u64::from(value) << 32,
                    0x08 => p.fb = p.fb & !0xFFFF_FFFF | u64::from(value & !0xFF),
                    0x0C => p.fb = p.fb & 0xFFFF_FFFF | u64::from(value) << 32,
                    0x10 => p.is &= !value,
                    0x14 => p.ie = value,
                    0x18 => {
                        let first = p.cmd & FRE == 0 && value & FRE != 0;
                        p.cmd = value & (ST | SUD_POD | FRE);
                        if p.cmd & ST == 0 {
                            (p.ci, p.next, p.halted) = (0, 0, false);
                        }
                        if first {
                            p.answer(ram, 0);
                        }
                    }
                    0x2C => {
                        // a link reset: DET 1, then 0
                        if value & 0xF == 1 {
                            (p.tfd, p.ci) = (BUSY, 0);
                        } else if p.sctl & 0xF == 1 {
                            (p.tfd, p.serr) = (READY, p.serr | 1 << 26);
                            p.answer(ram, 0);
                        }
                        p.sctl = value;
                    }
                    0x30 => p.serr &= !value,
                    0x38 if p.cmd & ST != 0 => p.ci |= value,
                    _ => {}
                }
            }
            _ => {}
        }
    }

    /// Carries out waiting commands.
    pub fn serve(&mut self, ram: Mem, backing: &mut dyn Backing) {
        let count = self.disks.len();
        let mut moved = 0;
        for i in 0..count {
            let at = (self.turn + i) % count;
            while moved < BUDGET {
                let port = &self.disks[at].0;
                if port.cmd & ST == 0 || port.ci == 0 || port.halted {
                    break;
                }
                // in the order of the slots, from the one after the last
                let slot = (port.next + port.ci.rotate_right(port.next).trailing_zeros()) % 32;
                moved += self.command(at, slot, ram, backing).max(4096);
            }
        }
        self.turn = (self.turn + 1) % count.max(1);
    }

    /// The command of `slot`; the bytes it moved or asked to move.
    fn command(&mut self, at: usize, slot: u32, ram: Mem, backing: &mut dyn Backing) -> usize {
        let Ahci { disks, bounce, .. } = self;
        let (port, overlay) = &mut disks[at];
        let header = port.clb.checked_add(u64::from(slot) * 32).and_then(|a| region(ram, a, 32));
        let Some(header) = header else {
            port.fail(ram, 4, HBFS);
            return 0;
        };
        let first = u32::from_le_bytes(get(ram, header));
        let table = u64::from_le_bytes(get(ram, header + 8)) & !0x7F;
        let Some(fis_at) = region(ram, table, 0x80) else {
            port.fail(ram, 4, HBFS);
            return 0;
        };
        let fis: [u8; 20] = get(ram, fis_at);
        let done = |port: &mut Port| {
            port.ci &= !(1 << slot);
            port.next = (slot + 1) % 32;
        };
        if fis[0] != 0x27 {
            port.fail(ram, 4, TFES);
            return 0;
        }
        if fis[1] & 0x80 == 0 {
            // the control register: a software reset ends with the signature
            done(port);
            if fis[15] & 4 == 0 {
                port.tfd = READY;
                port.answer(ram, 0);
                port.is |= DHRS;
            }
            return 0;
        }
        let mut buffers = Buffers { table: table + 0x80, entries: first >> 16, index: 0, at: 0, left: 0 };
        let command = ata::decode(&fis, overlay.sectors());
        let (result, moved) = match command {
            Command::Read { sector, count } | Command::Write { sector, count } => {
                let writes = matches!(command, Command::Write { .. });
                transfer(overlay, backing, ram, &mut buffers, bounce, (sector, count), writes)
            }
            Command::Identify => {
                let data = ata::identify(at, overlay.sectors());
                (buffers.fill(ram, &data), data.len())
            }
            Command::Nothing => (true, 0),
            Command::Abort => (false, 0),
        };
        if !result {
            port.fail(ram, 4, TFES);
            return moved;
        }
        put(ram, header + 4, &(moved as u32).to_le_bytes());
        port.tfd = READY;
        done(port);
        if matches!(command, Command::Identify) {
            let mut setup = [0u8; 20];
            (setup[0], setup[1], setup[2], setup[15]) = (0x5F, 0x60, 0x58, READY as u8);
            setup[16..18].copy_from_slice(&(moved as u16).to_le_bytes());
            port.post(ram, 0x20, &setup);
            port.is |= PSS;
        } else {
            port.answer(ram, 0);
            port.is |= DHRS;
        }
        moved
    }
}

/// Moves `count` sectors from `sector` between the disk and the buffers; whether all of them arrived, and the bytes.
fn transfer(
    overlay: &mut Overlay,
    backing: &mut dyn Backing,
    ram: Mem,
    buffers: &mut Buffers,
    bounce: &mut Vec<u8>,
    (mut sector, count): (u64, u32),
    writes: bool,
) -> (bool, usize) {
    if bounce.is_empty() {
        if bounce.try_reserve_exact(BOUNCE).is_err() {
            return (false, 0);
        }
        bounce.resize(BOUNCE, 0);
    }
    let (total, mut moved) = (count as usize * SECTOR, 0);
    while moved < total {
        let part = &mut bounce[..(total - moved).min(BOUNCE)];
        let ok = if writes {
            buffers.drain(ram, part) && overlay.write(backing, sector, part)
        } else {
            overlay.read(backing, sector, part) && buffers.fill(ram, part)
        };
        if !ok {
            return (false, moved);
        }
        moved += part.len();
        sector = sector.saturating_add((part.len() / SECTOR) as u64);
    }
    (true, moved)
}
