//! The header checks of the PE loader, shared with `derptool pescan`, which includes this file by path: what the
//! scanner accepts is what the kernel accepts. Nothing of the kernel may be used here.

extern crate alloc;
use alloc::vec::Vec;

/// The biggest image the loader has room for (the address space of a Windows program: tables.rs).
pub const IMAGE_LIMIT: u64 = 1 << 28;
/// The most thread local storage a program may bring.
pub const TLS_LIMIT: u64 = 0x100_0000;
/// The most DLLs one image may import from, and the most functions from all of them.
pub const IMPORT_DLLS: u64 = 1024;
pub const IMPORT_LIMIT: u64 = 65536;
/// The room all DLLs loaded from files share, each rounded up to 64 KiB.
pub const DLL_ROOM: u64 = 0x500_0000;
/// The most sections Windows itself accepts.
const SECTION_LIMIT: u64 = 96;

/// A section: where it lies in the image, how long it is there, and what of the file is copied to its start.
pub struct Section {
    pub rva: u64,
    pub length: u64,
    pub raw: u64,
    pub copy: u64,
    pub flags: u64,
}

/// What the loader takes from the headers of a PE32+ file.
pub struct Header {
    pub entry: u64,
    pub image_base: u64,
    pub size: u64,
    pub headers: u64,
    pub imports: u64,
    pub relocations: u64,
    pub relocation_size: u64,
    pub tls: u64,
    pub sections: Vec<Section>,
}

/// `n` bytes of the file at `at`, or None if they are not all there.
pub fn bytes(file: &[u8], at: u64, n: u64) -> Option<&[u8]> {
    let end = at.checked_add(n)?;
    file.get(usize::try_from(at).ok()?..usize::try_from(end).ok()?)
}

/// A little endian number of `n` bytes at `at`.
pub fn number(file: &[u8], at: u64, n: u64) -> Option<u64> {
    Some(bytes(file, at, n)?.iter().rev().fold(0, |value, &b| value << 8 | b as u64))
}

/// Checks the headers and sections; the error says which check failed.
pub fn parse(file: &[u8]) -> Result<Header, &'static str> {
    const SHORT: &str = "damaged PE file: the headers are cut off";
    let number = |at: u64, n: u64| number(file, at, n).ok_or(SHORT);
    // without it the file is taken for a Linux program
    if bytes(file, 0, 2) != Some(&b"MZ"[..]) {
        return Err("not a Windows program: no MZ header");
    }
    let pe = number(0x3C, 4).unwrap_or(u64::MAX);
    // an MZ file without a PE header is a DOS program (DOS extender games too)
    if bytes(file, pe, 4) != Some(&b"PE\0\0"[..]) {
        return Err(
            "a DOS program (started through `run` or the explorer, it runs in the DOS machine), or a damaged file",
        );
    }
    match number(pe + 4, 2)? {
        0x8664 => {}
        0x14C => return Err("a 32-bit Windows image: only simple 32-bit console programs run, started with `run`"),
        _ => return Err("not an x86 Windows program"),
    }
    let (count, optional_size, optional) = (number(pe + 6, 2)?, number(pe + 20, 2)?, pe + 24);
    if number(optional, 2)? != 0x20B {
        return Err("not a PE32+ program");
    }
    let mut header = Header {
        entry: number(optional + 16, 4)?,
        image_base: number(optional + 24, 8)?,
        size: number(optional + 56, 4)?,
        headers: number(optional + 60, 4)?,
        imports: number(optional + 120, 4)?,
        relocations: number(optional + 152, 4)?,
        relocation_size: number(optional + 156, 4)?,
        tls: number(optional + 184, 4)?,
        sections: Vec::new(),
    };
    if header.size > IMAGE_LIMIT {
        return Err("the program's image is bigger than 256 MiB, more than DerpOS has room for yet");
    }
    if header.size == 0 || header.headers > header.size || header.entry >= header.size {
        return Err("damaged PE file: the image size, header size or entry point is wrong");
    }
    if count > SECTION_LIMIT {
        return Err("damaged PE file: too many sections");
    }
    for i in 0..count {
        let s = optional + optional_size + i * 40;
        let (virtual_size, rva, raw_size, raw) =
            (number(s + 8, 4)?, number(s + 12, 4)?, number(s + 16, 4)?, number(s + 20, 4)?);
        // a virtual size of 0 means the size of the data; data past the virtual size is file padding
        let length = if virtual_size == 0 { raw_size } else { virtual_size };
        let copy = raw_size.min(length);
        if rva.checked_add(length).is_none_or(|end| end > header.size) {
            return Err("damaged PE file: a section lies outside the image");
        }
        if copy > 0 && bytes(file, raw, copy).is_none() {
            return Err("damaged PE file: a section's data is cut off");
        }
        header.sections.push(Section { rva, length, raw, copy, flags: number(s + 36, 4)? });
    }
    Ok(header)
}
