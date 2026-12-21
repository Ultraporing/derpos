//! A loaded PE image and its table of function entries (.pdata). The tables are the program's data: nothing in them
//! is believed beyond the size of the image.

use core::ffi::c_void;

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    /// DerpOS answers from its list of the program's image and DLLs.
    fn RtlPcToFileHeader(pc: *const c_void, base: *mut *mut c_void) -> *mut c_void;
}

/// The headers of a well-formed image lie in its first page, which is always mapped.
const HEADER_LIMIT: u64 = 0x800;
const ENTRY: u64 = 12;

pub struct Image {
    pub base: u64,
    size: u64,
    table: u64,
    table_size: u64,
}

/// One entry of the table: where the function begins and where its unwind information is (RVAs), and the entry itself.
#[derive(Clone, Copy)]
pub struct Function {
    pub address: u64,
    pub begin: u32,
    pub unwind: u32,
}

/// The image the address lies in, if it is one: the base address.
pub fn module_of(pc: u64) -> Option<u64> {
    let mut base: *mut c_void = core::ptr::null_mut();
    unsafe { RtlPcToFileHeader(pc as *const c_void, &mut base) };
    (!base.is_null()).then_some(base as u64)
}

impl Image {
    /// The image at `base`, if its headers say it is a PE32+ image; the tables must lie inside it.
    pub fn at(base: u64) -> Option<Image> {
        if base == 0 || base & 0xFFF != 0 {
            return None;
        }
        let first = |at: u64| unsafe { ((base + at) as *const u32).read_unaligned() };
        if unsafe { (base as *const u16).read_unaligned() } != 0x5A4D {
            return None;
        }
        let pe = u64::from(first(0x3C));
        if pe > HEADER_LIMIT
            || first(pe) != 0x0000_4550
            || unsafe { ((base + pe + 24) as *const u16).read_unaligned() } != 0x20B
        {
            return None;
        }
        let (size, table, table_size) =
            (u64::from(first(pe + 0x50)), u64::from(first(pe + 0xA0)), u64::from(first(pe + 0xA4)));
        let inside = table.checked_add(table_size).is_some_and(|end| end <= size);
        Some(Image {
            base,
            size,
            table: if inside { table } else { 0 },
            table_size: if inside { table_size } else { 0 },
        })
    }

    /// Is the range inside the image?
    pub fn contains(&self, rva: u64, length: u64) -> bool {
        rva.checked_add(length).is_some_and(|end| end <= self.size)
    }

    pub fn byte(&self, rva: u64) -> Option<u8> {
        self.contains(rva, 1).then(|| unsafe { ((self.base + rva) as *const u8).read() })
    }

    pub fn word(&self, rva: u64) -> Option<u16> {
        self.contains(rva, 2).then(|| unsafe { ((self.base + rva) as *const u16).read_unaligned() })
    }

    pub fn dword(&self, rva: u64) -> Option<u32> {
        self.contains(rva, 4).then(|| unsafe { ((self.base + rva) as *const u32).read_unaligned() })
    }

    /// The entry of the function that contains the address (binary search: the table is sorted by address).
    pub fn function_at(&self, pc: u64) -> Option<Function> {
        let relative = pc.checked_sub(self.base).filter(|r| *r < self.size)?;
        let (mut low, mut high) = (0, self.table_size / ENTRY);
        while low < high {
            let middle = low + (high - low) / 2;
            let at = self.table + middle * ENTRY;
            let (begin, end) = (self.dword(at)?, self.dword(at + 4)?);
            if relative < u64::from(begin) {
                high = middle;
            } else if relative >= u64::from(end) {
                low = middle + 1;
            } else {
                return Some(Function { address: self.base + at, begin, unwind: self.dword(at + 8)? });
            }
        }
        None
    }

    /// The entry at an address inside the table (a chained unwind information names its parent this way).
    pub fn function_in(&self, rva: u64) -> Option<Function> {
        Some(Function { address: self.base + rva, begin: self.dword(rva)?, unwind: self.dword(rva + 8)? })
    }
}
