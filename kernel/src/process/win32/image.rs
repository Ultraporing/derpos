//! Reading a PE32 console program or DLL. The whole file is hostile: every offset, size and table is checked, and the image
//! is built in the kernel's own memory before any of it reaches the program. Nothing of the kernel may be used here:
//! derptool's tests include this file by path.

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;

#[path = "exports.rs"]
mod exports;
pub use exports::{Budget, Export, Target, Tls};

/// The biggest image a 32 bit program may have.
pub const IMAGE_LIMIT: u64 = 0x2800_0000; // ends below the DLLs (dlls.rs)
const SECTION_LIMIT: u64 = 96;
const DLL_LIMIT: u64 = 64;
/// The most imported functions, from all DLLs together.
pub const IMPORT_LIMIT: usize = 1024;
/// The longest name (C++ names are long).
const NAME_LIMIT: usize = 4096;
const MEMORY: &str = "not enough memory for the program and its DLLs";
const RELOCATION: &str = "damaged PE file: the relocation table is broken";
const IMPORTS: &str = "damaged PE file: the import table is broken";
const SHORT: &str = "damaged PE file: the headers are cut off";

/// A part of the image with its rights.
pub struct Section {
    pub rva: u64,
    pub length: u64,
    pub write: bool,
    pub execute: bool,
}

/// One function the image imports: the place of its address in the image, and who provides it.
pub struct Import {
    pub slot: u32,
    pub dll: String,
    /// `#n` for an import by number.
    pub name: String,
}

pub struct Image {
    /// The image as it lies in memory, relocated; the import slots are still to be filled.
    pub data: Vec<u8>,
    pub base: u32,
    pub entry: u32,
    pub headers: u64,
    pub sections: Vec<Section>,
    pub imports: Vec<Import>,
    pub tls: Option<Tls>,
    /// Of a DLL only.
    pub exports: Vec<Export>,
}

fn number(file: &[u8], at: u64, n: u64) -> Option<u64> {
    let range = usize::try_from(at).ok()?..usize::try_from(at.checked_add(n)?).ok()?;
    Some(file.get(range)?.iter().rev().fold(0, |value, &b| value << 8 | b as u64))
}

/// Is this a PE file for 32 bit x86? (What else is wrong with it, `load` says.)
pub fn is_pe32(file: &[u8]) -> bool {
    let pe = number(file, 0x3C, 4).filter(|_| file.starts_with(b"MZ"));
    pe.is_some_and(|pe| number(file, pe, 4) == Some(0x4550) && number(file, pe + 4, 2) == Some(0x14C))
}

/// The size of the image as the headers give it, before anything is checked.
pub fn size_of(file: &[u8]) -> Option<u64> {
    number(file, number(file, 0x3C, 4)?.checked_add(24 + 56)?, 4)
}

/// Builds a program's image. It goes to its own base if all of it lies in `window`, else to `fallback`.
pub fn load(file: &[u8], window: core::ops::Range<u64>, fallback: u32) -> Result<Image, &'static str> {
    build(file, Some(window), fallback, &mut Budget::default())
}

/// Builds a DLL's image at `base`; `budget` is shared by all DLLs of a program.
pub fn load_dll(file: &[u8], base: u32, budget: &mut Budget) -> Result<Image, &'static str> {
    build(file, None, base, budget)
}

/// A DLL is built without a `window`.
fn build(
    file: &[u8],
    window: Option<core::ops::Range<u64>>,
    fallback: u32,
    budget: &mut Budget,
) -> Result<Image, &'static str> {
    let n = |at: u64, size: u64| number(file, at, size).ok_or(SHORT);
    if !is_pe32(file) {
        return Err("not a 32-bit x86 Windows program");
    }
    let pe = n(0x3C, 4)?;
    let (count, optional_size, flags, optional) = (n(pe + 6, 2)?, n(pe + 20, 2)?, n(pe + 22, 2)?, pe + 24);
    let dll = window.is_none();
    if n(optional, 2)? != 0x10B || (flags & 0x2000 != 0) != dll {
        return Err(if dll { "not a PE32 DLL" } else { "not a PE32 program" });
    }
    if !dll && n(optional + 68, 2)? != 3 {
        return Err("only 32-bit console programs run, this one has windows of its own");
    }
    let (entry, preferred) = (n(optional + 16, 4)?, n(optional + 28, 4)?);
    let (size, headers) = (n(optional + 56, 4)?, n(optional + 60, 4)?);
    if size == 0 || size > IMAGE_LIMIT || headers > size || entry >= size {
        return Err("damaged PE file: the image size, header size or entry point is wrong");
    }
    let directories = n(optional + 92, 4)?;
    let directory = |index: u64| -> Result<(u64, u64), &'static str> {
        if index >= directories {
            return Ok((0, 0));
        }
        Ok((n(optional + 96 + index * 8, 4)?, n(optional + 100 + index * 8, 4)?))
    };
    if count > SECTION_LIMIT {
        return Err("damaged PE file: too many sections");
    }
    if size as usize > crate::mem::spare() {
        return Err(MEMORY);
    }
    let mut data = Vec::new();
    data.try_reserve_exact(size as usize).map_err(|_| MEMORY)?;
    data.resize(size as usize, 0);
    let headers = headers.min(file.len() as u64);
    data[..headers as usize].copy_from_slice(&file[..headers as usize]);
    let mut sections = Vec::new();
    for i in 0..count {
        let s = optional + optional_size + i * 40;
        let (virtual_size, rva, raw_size, raw) = (n(s + 8, 4)?, n(s + 12, 4)?, n(s + 16, 4)?, n(s + 20, 4)?);
        let length = if virtual_size == 0 { raw_size } else { virtual_size };
        let copy = raw_size.min(length);
        if rva.checked_add(length).is_none_or(|end| end > size) {
            return Err("damaged PE file: a section lies outside the image");
        }
        if copy > 0 {
            let source =
                file.get(raw as usize..(raw + copy) as usize).ok_or("damaged PE file: a section is cut off")?;
            data[rva as usize..(rva + copy) as usize].copy_from_slice(source);
        }
        let flags = n(s + 36, 4)?;
        sections.push(Section { rva, length, write: flags & 0x8000_0000 != 0, execute: flags & 0x2000_0000 != 0 });
    }
    let fits = window.is_some_and(|w| preferred >= w.start && preferred + size <= w.end && preferred % 0x1_0000 == 0);
    let base = if fits { preferred as u32 } else { fallback };
    if base as u64 != preferred {
        let (rva, length) = directory(5)?;
        if length == 0 {
            return Err("the program cannot be moved and its own address is not free");
        }
        relocate(&mut data, rva, length, base.wrapping_sub(preferred as u32))?;
    }
    let imports = imports(&data, directory(1)?.0, budget)?;
    let tls = exports::tls(&data, base, directory(9)?.0)?;
    let exports = if dll { exports::exports(&data, directory(0)?, budget)? } else { Vec::new() };
    // a DLL without an entry point has none to call
    let entry = if dll && entry == 0 { 0 } else { base + entry as u32 };
    Ok(Image { data, base, entry, headers, sections, imports, tls, exports })
}

fn put(data: &mut [u8], at: u64, value: u32) -> Option<()> {
    let at = usize::try_from(at).ok()?;
    data.get_mut(at..at.checked_add(4)?)?.copy_from_slice(&value.to_le_bytes());
    Some(())
}

fn relocate(data: &mut [u8], table: u64, length: u64, delta: u32) -> Result<(), &'static str> {
    let mut at = 0;
    while at + 8 <= length {
        let page = number(data, table + at, 4).ok_or(RELOCATION)?;
        let block = number(data, table + at + 4, 4).ok_or(RELOCATION)?;
        if block < 8 || block > length - at {
            return Err(RELOCATION);
        }
        for j in 0..(block - 8) / 2 {
            let entry = number(data, table + at + 8 + j * 2, 2).ok_or(RELOCATION)?;
            match entry >> 12 {
                0 => {}
                3 => {
                    let target = page + (entry & 0xFFF);
                    let value = number(data, target, 4).ok_or(RELOCATION)? as u32;
                    put(data, target, value.wrapping_add(delta)).ok_or(RELOCATION)?;
                }
                _ => return Err("unsupported relocation in the Windows program"),
            }
        }
        at += block;
    }
    Ok(())
}

/// A NUL terminated name in the image; anything but printable characters is refused, as it may be shown.
fn text(data: &[u8], at: u64) -> Result<String, &'static str> {
    let rest = usize::try_from(at).ok().and_then(|at| data.get(at..)).ok_or(IMPORTS)?;
    let end = rest.iter().take(NAME_LIMIT).position(|&b| b == 0).ok_or(IMPORTS)?;
    let name = &rest[..end];
    if name.is_empty() || !name.iter().all(u8::is_ascii_graphic) {
        return Err(IMPORTS);
    }
    let mut owned = room(name.len())?;
    owned.extend(name.iter().map(|&b| b as char));
    Ok(owned)
}

/// An empty text with room for `length` bytes: an allocation that fails ends the run, not the kernel.
fn room(length: usize) -> Result<String, &'static str> {
    let mut text = String::new();
    text.try_reserve_exact(length).map_err(|_| MEMORY)?;
    Ok(text)
}

/// `#n`, the name of an export or import by number.
fn numbered(number: u64) -> Result<String, &'static str> {
    let mut name = room(21)?;
    write!(name, "#{number}").map_err(|_| MEMORY)?;
    Ok(name)
}

fn copy(bytes: &[u8]) -> Result<Vec<u8>, &'static str> {
    let mut copy = Vec::new();
    copy.try_reserve_exact(bytes.len()).map_err(|_| MEMORY)?;
    copy.extend_from_slice(bytes);
    Ok(copy)
}

fn imports(data: &[u8], table: u64, budget: &mut Budget) -> Result<Vec<Import>, &'static str> {
    let mut found = Vec::new();
    if table == 0 {
        return Ok(found);
    }
    let n = |at: u64| number(data, at, 4).ok_or(IMPORTS);
    for i in 0..=DLL_LIMIT {
        let descriptor = table + i * 20;
        let (lookup, name, slots) = (n(descriptor)?, n(descriptor + 12)?, n(descriptor + 16)?);
        if name == 0 && slots == 0 {
            return Ok(found);
        }
        if i == DLL_LIMIT || slots == 0 {
            break;
        }
        let dll = text(data, name)?;
        for index in 0.. {
            let value = n(if lookup != 0 { lookup } else { slots } + index * 4)?;
            if value == 0 {
                break;
            }
            let slot = slots + index * 4;
            if found.len() >= IMPORT_LIMIT || slot + 4 > data.len() as u64 {
                return Err(IMPORTS);
            }
            let name = match value >> 31 {
                1 => numbered(value & 0xFFFF)?,
                _ => text(data, value + 2)?,
            };
            budget.name(dll.len() + name.len())?;
            let mut owned = room(dll.len())?;
            owned.push_str(&dll);
            found.try_reserve(1).map_err(|_| MEMORY)?;
            found.push(Import { slot: slot as u32, dll: owned, name });
        }
    }
    Err("too many imports")
}
