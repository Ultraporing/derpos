//! The NE (New Executable) file of a 16 bit Windows program: header, segment table, imported modules and the
//! relocations of each segment. The file is hostile: every table is read with bounds, the segments, their sizes and
//! the places patched are limited, and what this loader does not know is refused.

use super::api;
use alloc::vec;
use alloc::vec::Vec;

/// Segments a program may have (the thunks get one more LDT entry).
pub const MAX_SEGMENTS: usize = 32;
/// Places all relocations of a program may patch together.
const MAX_PATCHES: usize = 0x1_0000;
const BAD: &str = "damaged NE file";

pub struct Segment {
    /// The whole segment as it is in memory: file data, then zeros.
    pub data: Vec<u8>,
    pub code: bool,
}

pub struct Image {
    pub segments: Vec<Segment>,
    /// Segment (from 1) and offset of the first instruction, and of the stack's top.
    pub entry: (u16, u16),
    pub stack: (u16, u32),
    /// The automatic data segment (0: none).
    pub data: u16,
    pub stack_size: u16,
    pub heap_size: u16,
}

/// The LDT selector of segment `number` (from 1): in the LDT, ring 3.
pub fn selector(number: usize) -> u16 {
    (number as u16) << 3 | 7
}

/// The selector of the thunks, which follow the program's segments.
fn thunk_selector(segments: usize) -> u16 {
    selector(segments + 1)
}

fn bytes(file: &[u8], at: usize, length: usize) -> Result<&[u8], &'static str> {
    file.get(at..at.checked_add(length).ok_or(BAD)?).ok_or(BAD)
}

fn word(file: &[u8], at: usize) -> Result<u16, &'static str> {
    let b = bytes(file, at, 2)?;
    Ok(u16::from_le_bytes([b[0], b[1]]))
}

/// Where the NE header lies, if the file is one.
fn header(file: &[u8]) -> Option<usize> {
    if !file.starts_with(b"MZ") {
        return None;
    }
    let at = u32::from_le_bytes(file.get(0x3C..0x40)?.try_into().ok()?) as usize;
    (file.get(at..at.checked_add(2)?)? == b"NE").then_some(at)
}

pub fn is_ne(file: &[u8]) -> bool {
    header(file).is_some()
}

/// Where a segment's bytes and relocations are.
struct Entry {
    offset: usize,
    length: usize,
    flags: u16,
    size: usize,
}

pub fn parse(file: &[u8]) -> Result<Image, &'static str> {
    let ne = header(file).ok_or(BAD)?;
    let field = |at: usize| word(file, ne + at);
    if field(0x0C)? & 0x8000 != 0 {
        return Err("a 16-bit Windows library cannot be run");
    }
    let (data, heap_size, stack_size) = (field(0x0E)?, field(0x10)?, field(0x12)?);
    let (ip, cs, sp, ss) = (field(0x14)?, field(0x16)?, field(0x18)?, field(0x1A)?);
    let count = field(0x1C)? as usize;
    if count == 0 || count > MAX_SEGMENTS || data as usize > count {
        return Err("unsupported number of segments in the NE file");
    }
    let table = ne + field(0x22)? as usize;
    let shift = match field(0x32)? {
        0 => 9,
        n if n <= 15 => n,
        _ => return Err(BAD),
    };
    let mut entries = Vec::with_capacity(count);
    for i in 0..count {
        let at = table + i * 8;
        let sector = word(file, at)? as usize;
        let length = match word(file, at + 2)? {
            0 if sector != 0 => 0x1_0000,
            n => n as usize,
        };
        let length = if sector == 0 { 0 } else { length };
        let flags = word(file, at + 4)?;
        let minimum = match word(file, at + 6)? {
            0 => 0x1_0000,
            n => n as usize,
        };
        let mut size = length.max(minimum);
        if i + 1 == data as usize {
            size += stack_size as usize + heap_size as usize;
        }
        if size > 0x1_0000 {
            return Err("a segment of the NE file is larger than 64 KiB");
        }
        entries.push(Entry { offset: sector << shift, length, flags, size });
    }
    let modules = modules(file, ne)?;
    let mut segments = Vec::with_capacity(count);
    let mut patches = 0;
    for e in &entries {
        let mut data = vec![0u8; e.size];
        data[..e.length].copy_from_slice(bytes(file, e.offset, e.length)?);
        if e.flags & 0x100 != 0 {
            relocate(file, e, &mut data, &entries, &modules, &mut patches)?;
        }
        segments.push(Segment { data, code: e.flags & 1 == 0 });
    }
    let code = segments.get((cs as usize).wrapping_sub(1)).filter(|s| s.code && (ip as usize) < s.data.len());
    code.ok_or("the NE file has no valid entry point")?;
    let stack = segments.get((ss as usize).wrapping_sub(1)).filter(|s| !s.code).ok_or("the NE file has no stack")?;
    // SP 0 in the automatic data segment: the stack lies behind the static data, the heap above it
    let top = match sp {
        0 if ss == data => {
            let e = &entries[ss as usize - 1];
            (e.size - heap_size as usize) as u32 & !1
        }
        0 => stack.data.len() as u32 & !1,
        n => n as u32,
    };
    if top < 64 || top as usize > stack.data.len() {
        return Err("the NE file has no valid stack");
    }
    Ok(Image { segments, entry: (cs, ip), stack: (ss, top), data, stack_size, heap_size })
}

/// The names of the imported modules.
fn modules(file: &[u8], ne: usize) -> Result<Vec<&[u8]>, &'static str> {
    let count = word(file, ne + 0x1E)? as usize;
    if count > 16 {
        return Err("the NE file imports too many modules");
    }
    let references = ne + word(file, ne + 0x28)? as usize;
    let names = ne + word(file, ne + 0x2A)? as usize;
    (0..count)
        .map(|i| {
            let at = names + word(file, references + i * 2)? as usize;
            let length = bytes(file, at, 1)?[0] as usize;
            bytes(file, at + 1, length)
        })
        .collect()
}

/// Applies the relocation records behind a segment's data to `data`.
fn relocate(
    file: &[u8],
    entry: &Entry,
    data: &mut [u8],
    segments: &[Entry],
    modules: &[&[u8]],
    patches: &mut usize,
) -> Result<(), &'static str> {
    let start = entry.offset + entry.length;
    let count = word(file, start)? as usize;
    for i in 0..count {
        let r = bytes(file, start + 2 + i * 8, 8)?;
        let (kind, flags) = (r[0], r[1]);
        let mut place = u16::from_le_bytes([r[2], r[3]]) as usize;
        let (first, second) = (u16::from_le_bytes([r[4], r[5]]), u16::from_le_bytes([r[6], r[7]]));
        let (segment, offset) = match flags & 3 {
            0 => {
                let number = r[4] as usize;
                if number == 0xFF {
                    return Err("movable segment references of NE files are not supported yet");
                }
                if number == 0 || number > segments.len() {
                    return Err(BAD);
                }
                (selector(number), second)
            }
            1 => {
                let module = modules.get((first as usize).wrapping_sub(1)).ok_or(BAD)?;
                let thunk = api::find(module, second).ok_or_else(|| api::missing(module, second))?;
                (thunk_selector(segments.len()), thunk)
            }
            _ => return Err("an import by name or a floating point fixup is not supported yet"),
        };
        let width = match kind {
            2 | 5 => 2,
            3 => 4,
            _ => return Err("unsupported relocation type in the NE file"),
        };
        let additive = flags & 4 != 0;
        // not additive: the word at each place holds the next place, 0xFFFF ends the chain
        loop {
            *patches += 1;
            if *patches > MAX_PATCHES {
                return Err("too many relocations in the NE file (a chain that loops?)");
            }
            let cell = data.get_mut(place..place + width).ok_or(BAD)?;
            let old = u16::from_le_bytes([cell[0], cell[1]]);
            let added = |value: u16| if additive { value.wrapping_add(old) } else { value };
            match kind {
                2 => cell.copy_from_slice(&segment.to_le_bytes()),
                5 => cell.copy_from_slice(&added(offset).to_le_bytes()),
                _ => {
                    cell[..2].copy_from_slice(&added(offset).to_le_bytes());
                    cell[2..].copy_from_slice(&segment.to_le_bytes());
                }
            }
            if additive || old == 0xFFFF {
                break;
            }
            place = old as usize;
        }
    }
    Ok(())
}
