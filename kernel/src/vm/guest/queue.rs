//! The virtqueue of the legacy virtio interface, in hostile guest memory: every address, index, length and chain is
//! checked. Uses nothing of the kernel, so `derptool` tests it.

/// Entries of a queue.
pub const QUEUE: u16 = 128;
const NEXT: u16 = 1;
const WRITE: u16 = 2;
const INDIRECT: u16 = 4;

/// A part of a request in guest memory.
#[derive(Clone, Copy, Default)]
pub struct Segment {
    pub at: usize,
    pub length: usize,
    /// The device writes it.
    pub write: bool,
}

pub type Chain = [Segment; QUEUE as usize];

pub fn get<const N: usize>(ram: &[u8], at: usize) -> [u8; N] {
    let mut out = [0; N];
    if let Some(bytes) = at.checked_add(N).and_then(|end| ram.get(at..end)) {
        out.copy_from_slice(bytes);
    }
    out
}

pub fn put(ram: &mut [u8], at: usize, bytes: &[u8]) {
    if let Some(to) = at.checked_add(bytes.len()).and_then(|end| ram.get_mut(at..end)) {
        to.copy_from_slice(bytes);
    }
}

/// Where the parts of a queue are.
pub struct Rings {
    table: usize,
    available: usize,
    used: usize,
}

impl Rings {
    /// The queue at guest page `page` (0: none), if it lies wholly in guest memory.
    pub fn at(ram: &[u8], page: u32) -> Option<Rings> {
        let size = usize::from(QUEUE);
        let table = (u64::from(page) << 12).try_into().ok().filter(|&t: &usize| t != 0)?;
        let available = usize::checked_add(table, size * 16)?;
        let used = available.checked_add(6 + size * 2)?.checked_next_multiple_of(4096)?;
        (used.checked_add(6 + size * 8)? <= ram.len()).then_some(Rings { table, available, used })
    }

    /// How many requests wait behind the `seen` ones; more than `QUEUE` is nonsense.
    pub fn waiting(&self, ram: &[u8], seen: u16) -> u16 {
        u16::from_le_bytes(get(ram, self.available + 2)).wrapping_sub(seen)
    }

    /// The first descriptor of request number `seen`.
    pub fn head(&self, ram: &[u8], seen: u16) -> u16 {
        u16::from_le_bytes(get(ram, self.available + 4 + usize::from(seen % QUEUE) * 2))
    }

    /// Hands the request back to the guest.
    pub fn done(&self, ram: &mut [u8], head: u16, written: usize) {
        let index = u16::from_le_bytes(get(ram, self.used + 2));
        let at = self.used + 4 + usize::from(index % QUEUE) * 8;
        put(ram, at, &u32::from(head).to_le_bytes());
        put(ram, at + 4, &(written as u32).to_le_bytes());
        put(ram, self.used + 2, &index.wrapping_add(1).to_le_bytes());
    }

    /// The chain of descriptors from `head`: how many, or `None` for one that leaves the table or guest memory, loops
    /// or is longer than the queue.
    pub fn chain(&self, ram: &[u8], head: u16, out: &mut Chain) -> Option<usize> {
        let mut index = head;
        for (count, segment) in out.iter_mut().enumerate() {
            if index >= QUEUE {
                return None;
            }
            let at = self.table + usize::from(index) * 16;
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
}
