//! The guest's physical memory as the host reaches it (its RAM from 0, a firmware image that ends at 4 GiB) and the
//! walk through the guest's page tables. All of it is hostile. Uses nothing of the kernel, so `derptool` tests it.

const TOP: u64 = 1 << 32;
const PRESENT: u64 = 1;
const WRITABLE: u64 = 1 << 1;
const USER: u64 = 1 << 2;
const LARGE: u64 = 1 << 7;
const ADDRESS: u64 = 0x000F_FFFF_FFFF_F000;

pub struct Space<'a> {
    pub ram: &'a mut [u8],
    /// The firmware region; empty without firmware.
    pub rom: &'a mut [u8],
}

impl Space<'_> {
    /// `length` bytes at the guest physical address `at`, if all of them are RAM or all of them firmware.
    pub fn at(&mut self, at: u64, length: usize) -> Option<&mut [u8]> {
        let rom = TOP - self.rom.len() as u64;
        let (memory, at) = if at >= rom { (&mut *self.rom, at - rom) } else { (&mut *self.ram, at) };
        let at = usize::try_from(at).ok()?;
        memory.get_mut(at..at.checked_add(length)?)
    }

    fn entry(&mut self, at: u64, bytes: usize) -> Option<u64> {
        let mut value = [0; 8];
        value[..bytes].copy_from_slice(self.at(at, bytes)?);
        Some(u64::from_le_bytes(value))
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
    pub fn translate(&self, space: &mut Space, at: u64, write: bool, user: bool) -> Result<u64, u32> {
        if self.cr0 >> 31 & 1 == 0 {
            return Ok(at & 0xFFFF_FFFF);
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
        for &shift in shifts {
            let entry = space.entry(table + (at >> shift & ((1 << bits) - 1)) * bytes as u64, bytes).ok_or(fault)?;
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
                return Ok(entry & ADDRESS & !inside | at & inside);
            }
            table = entry & ADDRESS;
        }
        Err(fault)
    }
}
