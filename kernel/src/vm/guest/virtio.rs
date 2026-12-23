//! A virtio block device with the legacy PCI interface (virtio 1.0, "legacy interface"; all registers are I/O ports,
//! so no instruction has to be decoded). The queue lies in guest memory and is hostile: every address, index, length
//! and chain is checked, and the work per call is bounded. Uses nothing of the kernel, so `derptool` tests it.

use super::overlay::{Backing, Overlay, SECTOR};

/// Entries of the one queue.
pub const QUEUE: u16 = 128;
/// Bytes of data one request may move.
const REQUEST_MAX: usize = 16 << 20;
/// Bytes moved in one call before the guest gets its turn again.
const BUDGET: usize = 8 << 20;

const F_SEG_MAX: u32 = 1 << 2;
const F_FLUSH: u32 = 1 << 9;
const NEXT: u16 = 1;
const WRITE: u16 = 2;
const INDIRECT: u16 = 4;
const NEEDS_RESET: u8 = 0x40;
const OK: u8 = 0;
const IOERR: u8 = 1;
const UNSUPPORTED: u8 = 2;

#[derive(Clone, Copy, Default)]
struct Segment {
    at: usize,
    length: usize,
    write: bool,
}

pub struct Block {
    overlay: Overlay,
    features: u32,
    /// Guest page number of the queue (0: none).
    page: u32,
    select: u16,
    status: u8,
    interrupt: u8,
    /// The next entry of the available ring to take.
    seen: u16,
    notified: bool,
}

fn get<const N: usize>(ram: &[u8], at: usize) -> [u8; N] {
    let mut out = [0; N];
    if let Some(bytes) = at.checked_add(N).and_then(|end| ram.get(at..end)) {
        out.copy_from_slice(bytes);
    }
    out
}

fn put(ram: &mut [u8], at: usize, bytes: &[u8]) {
    if let Some(to) = at.checked_add(bytes.len()).and_then(|end| ram.get_mut(at..end)) {
        to.copy_from_slice(bytes);
    }
}

/// Where the parts of the queue are.
struct Rings {
    table: usize,
    available: usize,
    used: usize,
}

impl Block {
    pub fn new(overlay: Overlay) -> Block {
        Block { overlay, features: 0, page: 0, select: 0, status: 0, interrupt: 0, seen: 0, notified: false }
    }

    /// The level of the interrupt line: a completion that has not been looked at.
    pub fn line(&self) -> bool {
        self.interrupt != 0
    }

    /// `IN` from the device's ports: `offset` within them, `bytes` 1, 2 or 4.
    pub fn read(&mut self, offset: u16, bytes: u8) -> u32 {
        // the configuration: capacity in sectors (0), size_max (8, not offered), seg_max (12)
        let mut config = [0u8; 16];
        config[..8].copy_from_slice(&self.overlay.sectors().to_le_bytes());
        config[12..].copy_from_slice(&u32::from(QUEUE - 2).to_le_bytes());
        match offset {
            0 => F_SEG_MAX | F_FLUSH,
            4 => self.features,
            8 => self.page,
            12 if self.select == 0 => u32::from(QUEUE),
            14 => u32::from(self.select),
            18 => u32::from(self.status),
            19 => u32::from(core::mem::take(&mut self.interrupt)),
            20.. => {
                let mut value = [0; 4];
                for (i, b) in value.iter_mut().enumerate().take(usize::from(bytes)) {
                    *b = config.get(usize::from(offset - 20) + i).copied().unwrap_or(0);
                }
                u32::from_le_bytes(value)
            }
            _ => 0,
        }
    }

    pub fn write(&mut self, offset: u16, value: u32) {
        match offset {
            4 => self.features = value & (F_SEG_MAX | F_FLUSH),
            8 if self.select == 0 => (self.page, self.seen) = (value, 0),
            14 => self.select = value as u16,
            16 if value as u16 == 0 => self.notified = true,
            18 if value as u8 == 0 => {
                // reset
                (self.features, self.page, self.select, self.status) = (0, 0, 0, 0);
                (self.interrupt, self.seen, self.notified) = (0, 0, false);
            }
            18 => self.status = value as u8 | self.status & NEEDS_RESET,
            _ => {}
        }
    }

    /// The queue, if the guest has set one up that lies wholly in its memory.
    fn rings(&self, ram: &[u8]) -> Option<Rings> {
        let size = usize::from(QUEUE);
        let table = (u64::from(self.page) << 12).try_into().ok().filter(|&t: &usize| t != 0)?;
        let available = usize::checked_add(table, size * 16)?;
        let used = available.checked_add(6 + size * 2)?.checked_next_multiple_of(4096)?;
        (used.checked_add(6 + size * 8)? <= ram.len()).then_some(Rings { table, available, used })
    }

    /// Serves waiting requests, if the guest has rung the bell.
    pub fn serve(&mut self, ram: &mut [u8], backing: &mut dyn Backing) {
        if !self.notified || self.status & NEEDS_RESET != 0 {
            return;
        }
        let Some(rings) = self.rings(ram) else {
            self.notified = false;
            return;
        };
        let mut moved = 0;
        while moved < BUDGET {
            let waiting = u16::from_le_bytes(get(ram, rings.available + 2)).wrapping_sub(self.seen);
            if waiting == 0 {
                self.notified = false;
                return;
            }
            if waiting > QUEUE {
                self.status |= NEEDS_RESET;
                return;
            }
            let entry = rings.available + 4 + usize::from(self.seen % QUEUE) * 2;
            let head = u16::from_le_bytes(get(ram, entry));
            self.seen = self.seen.wrapping_add(1);
            let (written, asked) = self.request(ram, backing, &rings, head);
            // what the request asks to move counts, also where nothing goes into guest memory (a write, a failure)
            moved += written.max(asked).max(4096);
            let index = u16::from_le_bytes(get(ram, rings.used + 2));
            let at = rings.used + 4 + usize::from(index % QUEUE) * 8;
            put(ram, at, &u32::from(head).to_le_bytes());
            put(ram, at + 4, &(written as u32).to_le_bytes());
            put(ram, rings.used + 2, &index.wrapping_add(1).to_le_bytes());
            self.interrupt |= 1;
        }
    }

    /// The chain of descriptors from `head`: how many, or `None` for one that leaves the table or guest memory, loops
    /// or is longer than the queue.
    fn chain(ram: &[u8], rings: &Rings, head: u16, out: &mut [Segment; QUEUE as usize]) -> Option<usize> {
        let mut index = head;
        for (count, segment) in out.iter_mut().enumerate() {
            if index >= QUEUE {
                return None;
            }
            let at = rings.table + usize::from(index) * 16;
            let address = usize::try_from(u64::from_le_bytes(get(ram, at))).ok()?;
            let length = u32::from_le_bytes(get(ram, at + 8)) as usize;
            let flags = u16::from_le_bytes(get(ram, at + 12));
            if flags & INDIRECT != 0 || address.checked_add(length)? > ram.len() {
                return None;
            }
            *segment = Segment { at: address, length, write: flags & WRITE != 0 };
            if flags & NEXT == 0 {
                return Some(count + 1);
            }
            index = u16::from_le_bytes(get(ram, at + 14));
        }
        None
    }

    /// One request: a header, the data, one status byte. Returns the bytes written into guest memory and the length
    /// of the data it names.
    fn request(&mut self, ram: &mut [u8], backing: &mut dyn Backing, rings: &Rings, head: u16) -> (usize, usize) {
        let mut chain = [Segment::default(); QUEUE as usize];
        let Some(count) = Self::chain(ram, rings, head, &mut chain) else { return (0, 0) };
        let [header, data @ .., status] = &chain[..count] else { return (0, 0) };
        if header.write || header.length < 16 || !status.write || status.length == 0 {
            return (0, 0);
        }
        let asked = data.iter().fold(0usize, |sum, s| sum.saturating_add(s.length));
        let kind = u32::from_le_bytes(get(ram, header.at));
        let sector = u64::from_le_bytes(get(ram, header.at + 8));
        let (result, written) = self.transfer(ram, backing, kind, sector, data);
        ram[status.at] = result;
        (written + 1, asked)
    }

    fn transfer(
        &mut self,
        ram: &mut [u8],
        backing: &mut dyn Backing,
        kind: u32,
        mut sector: u64,
        data: &[Segment],
    ) -> (u8, usize) {
        let total = data.iter().try_fold(0usize, |sum, s| sum.checked_add(s.length));
        if total.is_none_or(|t| t > REQUEST_MAX) {
            return (IOERR, 0);
        }
        let mut written = 0;
        match kind {
            0 | 1 => {
                for s in data {
                    let bytes = &mut ram[s.at..s.at + s.length];
                    let ok = s.write == (kind == 0)
                        && if kind == 0 {
                            self.overlay.read(backing, sector, bytes)
                        } else {
                            self.overlay.write(backing, sector, bytes)
                        };
                    if !ok {
                        return (IOERR, written);
                    }
                    written += if kind == 0 { s.length } else { 0 };
                    sector = sector.saturating_add((s.length / SECTOR) as u64);
                }
                (OK, written)
            }
            4 => (OK, 0), // flush: the changes live in memory
            8 => {
                // the serial number
                for s in data.iter().filter(|s| s.write) {
                    let n = s.length.min(20 - written);
                    put(ram, s.at, &b"derpos-overlay\0\0\0\0\0\0"[written..written + n]);
                    written += n;
                }
                (OK, written)
            }
            _ => (UNSUPPORTED, 0),
        }
    }
}
