//! Loads a relocatable ELF object (a Linux module): lays out its sections, resolves the names it imports against
//! earlier modules and `exports`, and applies the relocations. Anything not understood is refused, nothing is
//! truncated.
//!
//! Modules are built for the top or bottom 2 GiB (`-mcmodel=kernel`), so they go below 2 GiB. A function of DerpOS
//! is reached through a stub in the module, which also aligns the stack: Linux keeps it 8 byte aligned only.

use super::exports;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

const BAD: &str = "damaged module";
const MAX_SIZE: usize = 64 << 20;
/// Bytes of one stub.
const STUB: usize = 32;

/// What loaded modules define, for the modules that follow.
pub type Symbols = BTreeMap<String, u64>;

/// push rbp; mov rbp, rsp; and rsp, -16; call [rip + 2]; leave; ret; the address
fn stub(address: u64) -> [u8; STUB] {
    let mut code = [0xCCu8; STUB];
    code[..16].copy_from_slice(&[0x55, 0x48, 0x89, 0xE5, 0x48, 0x83, 0xE4, 0xF0, 0xFF, 0x15, 2, 0, 0, 0, 0xC9, 0xC3]);
    code[16..24].copy_from_slice(&address.to_le_bytes());
    code
}

#[derive(Clone, Copy)]
#[repr(C, align(4096))]
struct Page([u8; 4096]);

struct Section {
    /// Offset of the name in the section name table.
    name: u32,
    kind: u32,
    flags: u64,
    offset: usize,
    size: usize,
    link: usize,
    info: usize,
    align: usize,
}

pub struct Module {
    /// The sections in memory; the code runs from here.
    image: Vec<Page>,
    names: Vec<(String, u64)>,
}

fn bytes<const N: usize>(file: &[u8], at: usize) -> Result<[u8; N], &'static str> {
    file.get(at..at.checked_add(N).ok_or(BAD)?).and_then(|b| b.try_into().ok()).ok_or(BAD)
}
fn u16_at(file: &[u8], at: usize) -> Result<u16, &'static str> {
    Ok(u16::from_le_bytes(bytes(file, at)?))
}
fn u32_at(file: &[u8], at: usize) -> Result<u32, &'static str> {
    Ok(u32::from_le_bytes(bytes(file, at)?))
}
fn u64_at(file: &[u8], at: usize) -> Result<u64, &'static str> {
    Ok(u64::from_le_bytes(bytes(file, at)?))
}
fn size_at(file: &[u8], at: usize) -> Result<usize, &'static str> {
    usize::try_from(u64_at(file, at)?).map_err(|_| BAD)
}

fn sections(file: &[u8]) -> Result<Vec<Section>, &'static str> {
    // 64 bit, little endian, relocatable, x86-64
    if file.get(..6) != Some(b"\x7fELF\x02\x01") || u16_at(file, 16)? != 1 || u16_at(file, 18)? != 62 {
        return Err("not a relocatable x86-64 object");
    }
    let (table, count) = (size_at(file, 40)?, u16_at(file, 60)? as usize);
    (0..count)
        .map(|i| {
            let at = table.checked_add(i * 64).ok_or(BAD)?;
            Ok(Section {
                name: u32_at(file, at)?,
                kind: u32_at(file, at + 4)?,
                flags: u64_at(file, at + 8)?,
                offset: size_at(file, at + 24)?,
                size: size_at(file, at + 32)?,
                link: u32_at(file, at + 40)? as usize,
                info: u32_at(file, at + 44)? as usize,
                align: size_at(file, at + 48)?.max(1),
            })
        })
        .collect()
}

/// Bytes of a `.modinfo` section that are still read (the largest drivers have a few KiB).
const MAX_MODINFO: usize = 256 << 10;

/// The `alias=` strings of the `.modinfo` section of a module: the devices it serves (`MODULE_DEVICE_TABLE`).
/// `None` if the file cannot be read that far.
pub fn aliases(file: &[u8]) -> Option<Vec<&[u8]>> {
    let sections = sections(file).ok()?;
    let names_at = sections.get(u16_at(file, 62).ok()? as usize)?.offset;
    let is_modinfo = |s: &&Section| {
        let name = names_at.checked_add(s.name as usize).and_then(|at| file.get(at..));
        name.is_some_and(|n| n.starts_with(b".modinfo\0"))
    };
    let Some(info) = sections.iter().find(is_modinfo) else { return Some(Vec::new()) };
    if info.size > MAX_MODINFO {
        return None;
    }
    let data = file.get(info.offset..info.offset.checked_add(info.size)?)?;
    Some(data.split(|&b| b == 0).filter_map(|entry| entry.strip_prefix(b"alias=")).collect())
}

const PROGBITS: u32 = 1;

/// Tables of places Linux patches or looks up at run time, which DerpOS does not do. The configuration keeps them
/// out; if one appears anyway, the module is not run half prepared. (`.smp_locks` cannot occur without SMP.)
/// `.altinstructions` is let through on purpose: the instructions in place work on every processor, the replacements
/// are only faster, and they are not put in.
const UNSUPPORTED: [&str; 11] = [
    ".smp_locks",
    ".parainstructions",
    "__jump_table",
    "__ex_table",
    ".static_call_sites",
    ".retpoline_sites",
    ".return_sites",
    ".call_sites",
    ".ibt_endbr_seal",
    "__mcount_loc",
    "__patchable_function_entries",
];
const SYMTAB: u32 = 2;
const RELA: u32 = 4;
const NOTE: u32 = 7;
const NOBITS: u32 = 8;
const UNWIND: u32 = 0x7000_0001;
const ALLOC: u64 = 2;

impl Drop for Module {
    /// The memory goes back to the heap, so its warnings no longer count.
    fn drop(&mut self) {
        let start = crate::phys::of(self.image.as_ptr());
        super::warn::remove(start..start + (self.image.len() * 4096) as u64);
    }
}

impl Module {
    pub fn load(file: &[u8], symbols: &mut Symbols) -> Result<Module, &'static str> {
        let sections = sections(file)?;
        let names_at = sections.get(u16_at(file, 62)? as usize).ok_or(BAD)?.offset;
        for s in &sections {
            let name = file.get(names_at.checked_add(s.name as usize).ok_or(BAD)?..).ok_or(BAD)?;
            let name = name.split(|&b| b == 0).next().ok_or(BAD)?;
            if UNSUPPORTED.iter().any(|u| u.as_bytes() == name) {
                crate::println!("module has the section {}", String::from_utf8_lossy(name));
                return Err("module needs run time patching DerpOS does not do");
            }
        }
        // where each section goes in the image
        let mut places: Vec<Option<usize>> = Vec::new();
        let mut size = 0usize;
        for s in &sections {
            // notes only describe the module, and nothing unwinds it (`.eh_frame` of objects NVIDIA ships)
            if s.flags & ALLOC == 0 || matches!(s.kind, NOTE | UNWIND) {
                places.push(None);
                continue;
            }
            if !(s.kind == PROGBITS || s.kind == NOBITS) || s.size > MAX_SIZE || !s.align.is_power_of_two() {
                return Err("module has a section of an unknown kind");
            }
            if s.align > 4096 {
                return Err(BAD);
            }
            size = size.next_multiple_of(s.align);
            places.push(Some(size));
            size += s.size;
            if size > MAX_SIZE {
                return Err("module too big");
            }
        }
        // behind the sections: one stub for each name that may be one of DerpOS
        let symtab = sections.iter().find(|s| s.kind == SYMTAB).ok_or("module without symbols")?;
        if symtab.size > MAX_SIZE {
            return Err(BAD);
        }
        let mut next_stub = size.next_multiple_of(STUB);
        size = next_stub + symtab.size / 24 * STUB;
        let mut image = alloc::vec![Page([0; 4096]); size.div_ceil(4096).max(1)];
        // the identity map: below 2 GiB, as the modules need, and executable
        let base = crate::phys::of(image.as_mut_ptr());
        // the heap hands out the lowest block that fits, so this fails only if nothing below 2 GiB is free
        if base + (image.len() * 4096) as u64 > 1 << 31 {
            return Err("no memory for the module below 2 GiB");
        }
        // SAFETY: pages are plain bytes, and the slice covers exactly the vector
        let memory = unsafe { core::slice::from_raw_parts_mut(image.as_mut_ptr().cast::<u8>(), image.len() * 4096) };
        for (s, place) in sections.iter().zip(&places) {
            if let (Some(at), PROGBITS) = (place, s.kind) {
                let data = file.get(s.offset..s.offset.checked_add(s.size).ok_or(BAD)?).ok_or(BAD)?;
                memory[*at..*at + s.size].copy_from_slice(data);
            }
        }
        // the symbols: their addresses, and the names the module defines
        let strings = sections.get(symtab.link).ok_or(BAD)?;
        let strings = file.get(strings.offset..strings.offset.checked_add(strings.size).ok_or(BAD)?).ok_or(BAD)?;
        let mut values = Vec::new();
        let mut names = Vec::new();
        for i in 0..symtab.size / 24 {
            let at = symtab.offset.checked_add(i * 24).ok_or(BAD)?;
            let name = strings.get(u32_at(file, at)? as usize..).ok_or(BAD)?;
            let name = core::str::from_utf8(name.split(|&b| b == 0).next().ok_or(BAD)?).map_err(|_| BAD)?;
            let (bind, section, value) =
                (bytes::<1>(file, at + 4)?[0] >> 4, u16_at(file, at + 6)?, u64_at(file, at + 8)?);
            let address = match section {
                0 if i == 0 => Some(0),
                0 => match (symbols.get(name), exports::address(name)) {
                    (Some(&address), _) => Some(address),
                    (None, Some(address)) => {
                        memory[next_stub..next_stub + STUB].copy_from_slice(&stub(address));
                        next_stub += STUB;
                        Some(base + (next_stub - STUB) as u64)
                    }
                    (None, None) => {
                        crate::println!("module needs the unknown symbol {name}");
                        return Err("module needs functions DerpOS does not have");
                    }
                },
                0xFFF1 => Some(value), // absolute
                n => places.get(n as usize).copied().flatten().map(|p| base + p as u64 + value),
            };
            if bind != 0
                && section != 0
                && let Some(address) = address
            {
                names.push((String::from(name), address));
            }
            values.push(address);
        }
        for s in sections.iter().filter(|s| s.kind == RELA) {
            let Some(target) = places.get(s.info).copied().flatten() else { continue };
            let limit = target + sections[s.info].size;
            for i in 0..s.size / 24 {
                let at = s.offset.checked_add(i * 24).ok_or(BAD)?;
                let (offset, info, addend) = (size_at(file, at)?, u64_at(file, at + 8)?, u64_at(file, at + 16)?);
                let symbol = values.get((info >> 32) as usize).copied().flatten().ok_or(BAD)?;
                let place = target.checked_add(offset).ok_or(BAD)?;
                let value = symbol.wrapping_add(addend);
                let relative = value.wrapping_sub(base + place as u64);
                let far = "module relocation out of range";
                let (word, length) = match info as u32 {
                    1 => (value, 8),                                                       // R_X86_64_64
                    24 => (relative, 8),                                                   // PC64
                    2 | 4 => (i32::try_from(relative as i64).map_err(|_| far)? as u64, 4), // PC32, PLT32
                    10 => (u32::try_from(value).map_err(|_| far)? as u64, 4),              // 32
                    11 => (i32::try_from(value as i64).map_err(|_| far)? as u64, 4),       // 32S
                    _ => return Err("module has an unknown relocation"),
                };
                if place.checked_add(length).is_none_or(|end| end > limit) {
                    return Err(BAD);
                }
                memory[place..place + length].copy_from_slice(&word.to_le_bytes()[..length]);
            }
        }
        for (s, place) in sections.iter().zip(&places) {
            if let Some(at) = place
                && file.get(names_at.saturating_add(s.name as usize)..).is_some_and(|n| n.starts_with(b"__bug_table "))
            {
                super::warn::add(&memory[*at..*at + s.size], base + *at as u64);
            }
        }
        for (name, address) in &names {
            symbols.entry(name.clone()).or_insert(*address);
        }
        Ok(Module { image, names })
    }

    /// Does the module define `name`? (A library module has no `init_module`.)
    pub fn has(&self, name: &str) -> bool {
        self.names.iter().any(|n| n.0 == name)
    }

    /// Calls a function of the module that takes nothing and returns an int.
    ///
    /// # Safety
    /// The module is code that runs with all rights of the kernel; `name` must have this signature.
    pub unsafe fn run(&self, name: &str) -> Result<i32, &'static str> {
        let &(_, address) = self.names.iter().find(|n| n.0 == name).ok_or("module has no such function")?;
        let start = crate::phys::of(self.image.as_ptr());
        if address < start || address >= start + (self.image.len() * 4096) as u64 {
            return Err(BAD);
        }
        // SAFETY: the caller's promise; the kernel's memory is executable
        let function: extern "sysv64" fn() -> i32 = unsafe { core::mem::transmute(address as usize) };
        Ok(function())
    }
}
