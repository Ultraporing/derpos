//! The guest's physical memory as the host reaches it (its RAM from 0, a firmware image that ends at 4 GiB) and the
//! walk through the guest's page tables. All of it is hostile. Uses nothing of the kernel, so `derptool` tests it.

use super::guestmem::Mem;

const TOP: u64 = 1 << 32;
const PRESENT: u64 = 1;
const WRITABLE: u64 = 1 << 1;
const USER: u64 = 1 << 2;
const LARGE: u64 = 1 << 7;
const ACCESSED: u8 = 1 << 5;
const DIRTY: u8 = 1 << 6;
const ADDRESS: u64 = 0x000F_FFFF_FFFF_F000;

pub struct Space<'a> {
    pub ram: Mem<'a>,
    /// The firmware region; empty without firmware.
    pub rom: Mem<'a>,
}

impl<'a> Space<'a> {
    /// Which of the two has the guest physical address `at`, and where in it.
    fn region(&self, at: u64) -> Option<(Mem<'a>, usize)> {
        let rom = TOP - self.rom.len() as u64;
        let (memory, at) = if at >= rom { (self.rom, at - rom) } else { (self.ram, at) };
        Some((memory, usize::try_from(at).ok()?))
    }

    /// Fills `out` from `at`, if all of it is RAM or all of it firmware; else false.
    pub fn read(&self, at: u64, out: &mut [u8]) -> bool {
        self.region(at).is_some_and(|(memory, at)| memory.read(at, out))
    }

    /// Puts `bytes` at `at` under the same condition.
    pub fn write(&self, at: u64, bytes: &[u8]) -> bool {
        self.region(at).is_some_and(|(memory, at)| memory.write(at, bytes))
    }

    /// Sets `bits` in the byte at `at` of the RAM (in the firmware's image nothing changes).
    fn set_bits(&self, at: u64, bits: u8) {
        if let Some((memory, at)) = self.region(at).filter(|_| at < TOP - self.rom.len() as u64) {
            memory.set_bits(at, bits);
        }
    }

    fn entry(&self, at: u64, bytes: usize) -> Option<u64> {
        let mut value = [0; 8];
        self.read(at, &mut value[..bytes]).then(|| u64::from_le_bytes(value))
    }
}

/// The registers that say how the guest translates its addresses.
#[derive(Clone, Copy)]
pub struct Paging {
    pub cr0: u64,
    pub cr3: u64,
    pub cr4: u64,
    pub efer: u64,
}

impl Paging {
    /// Where the linear address `at` lies in guest physical memory; `Err` is the error code of the page fault the
    /// processor would raise. `user`: the access is made at privilege level 3.
    pub fn translate(&self, space: &Space, at: u64, write: bool, user: bool) -> Result<u64, u32> {
        self.walk(space, at, write, user).map(|(physical, _)| physical)
    }

    /// `translate` for an access the host makes in the processor's place: the entries it went through are marked
    /// accessed, and for a write the last one dirty.
    pub fn access(&self, space: &Space, at: u64, write: bool, user: bool) -> Result<u64, u32> {
        let (physical, entries) = self.walk(space, at, write, user)?;
        let mut used = entries.into_iter().flatten().peekable();
        while let Some(entry) = used.next() {
            let dirty = write && used.peek().is_none();
            space.set_bits(entry, if dirty { ACCESSED | DIRTY } else { ACCESSED });
        }
        Ok(physical)
    }

    /// The physical address, and where the entries that led there lie.
    fn walk(&self, space: &Space, at: u64, write: bool, user: bool) -> Result<(u64, [Option<u64>; 4]), u32> {
        let mut entries = [None; 4];
        if self.cr0 >> 31 & 1 == 0 {
            return Ok((at & 0xFFFF_FFFF, entries));
        }
        let fault = u32::from(write) << 1 | u32::from(user) << 2;
        // (shifts of the levels, bits per level, bytes per entry, first table)
        let (shifts, bits, bytes, mut table): (&[u32], u32, usize, u64) = if self.efer >> 10 & 1 != 0 {
            (&[39, 30, 21, 12], 9, 8, self.cr3 & ADDRESS)
        } else if self.cr4 >> 5 & 1 != 0 {
            let pointer = (self.cr3 & 0xFFFF_FFE0) + (at >> 30 & 3) * 8;
            let pointer = space.entry(pointer, 8).filter(|e| e & PRESENT != 0).ok_or(fault)?;
            (&[21, 12], 9, 8, pointer & ADDRESS)
        } else {
            (&[22, 12], 10, 4, self.cr3 & 0xFFFF_F000)
        };
        let mut rights = WRITABLE | USER;
        for (level, &shift) in shifts.iter().enumerate() {
            let place = table + (at >> shift & ((1 << bits) - 1)) * bytes as u64;
            entries[level] = Some(place);
            let entry = space.entry(place, bytes).ok_or(fault)?;
            if entry & PRESENT == 0 {
                return Err(fault);
            }
            rights &= entry;
            let large = entry & LARGE != 0 && shift < 39 && shift > 12 && (bytes == 8 || self.cr4 >> 4 & 1 != 0);
            if shift == 12 || large {
                let denied =
                    user && rights & USER == 0 || write && rights & WRITABLE == 0 && (user || self.cr0 >> 16 & 1 != 0);
                if denied {
                    return Err(fault | 1);
                }
                let inside = (1u64 << shift) - 1;
                return Ok((entry & ADDRESS & !inside | at & inside, entries));
            }
            table = entry & ADDRESS;
        }
        Err(fault)
    }
}
