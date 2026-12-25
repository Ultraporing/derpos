//! The NE (New Executable) file of a 16 bit Windows program: header, segment table, entry table, imported modules and
//! the relocations of each segment. The file is hostile: every table is read with bounds, the segments, their sizes
//! and the places patched are limited, and what this loader does not know is refused.

use super::api;
use super::resources::{self, Resource};
use alloc::vec;
use alloc::vec::Vec;

/// Segments a program may have (thunks, PSP, environment and global memory need LDT entries too).
pub const MAX_SEGMENTS: usize = 128;
/// Places all relocations of a program may patch together.
const MAX_PATCHES: usize = 0x1_0000;
/// Entry points the entry table may name.
const MAX_ENTRIES: usize = 4096;
/// Room the automatic data segment gets for its local heap at least, as far as 64 KiB allow: Windows grows it.
const LOCAL_ROOM: usize = 0x2000;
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
    /// Where the local heap of the data segment starts and ends.
    pub heap: (u32, u32),
    pub stack_size: u16,
    pub heap_size: u16,
    pub resources: Vec<Resource>,
}

/// The LDT selector of segment `number` (from 1): in the LDT, ring 3.
pub fn selector(number: usize) -> u16 {
    (number as u16) << 3 | 7
}

/// The selector of the thunks, which follow the program's segments.
pub fn thunk_selector(segments: usize) -> u16 {
    selector(segments + 1)
}

fn bytes(file: &[u8], at: usize, length: usize) -> Result<&[u8], &'static str> {
    file.get(at..at.checked_add(length).ok_or(BAD)?).ok_or(BAD)
}

fn word(file: &[u8], at: usize) -> Result<u16, &'static str> {
    let b = bytes(file, at, 2)?;
    Ok(u16::from_le_bytes([b[0], b[1]]))
}

/// A string with a length byte in front.
fn counted(file: &[u8], at: usize) -> Result<&[u8], &'static str> {
    let length = bytes(file, at, 1)?[0] as usize;
    bytes(file, at + 1, length)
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

/// What relocations refer to.
struct Tables<'a> {
    segments: &'a [Entry],
    modules: Vec<&'a [u8]>,
    /// Where the imported names start.
    names: usize,
    /// Segment (from 1) and offset by entry ordinal (from 1); `None` for unused ordinals.
    entries: Vec<Option<(u8, u16)>>,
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
    let mut segments_in_file = Vec::with_capacity(count);
    let mut static_size = 0;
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
            static_size = size;
            size += stack_size as usize + heap_size as usize;
            if size <= 0x1_0000 {
                size = (static_size + stack_size as usize + (heap_size as usize).max(LOCAL_ROOM)).min(0x1_0000);
            }
        }
        if size > 0x1_0000 {
            return Err("a segment of the NE file is larger than 64 KiB");
        }
        segments_in_file.push(Entry { offset: sector << shift, length, flags, size });
    }
    let tables = Tables {
        segments: &segments_in_file,
        modules: modules(file, ne)?,
        names: ne + field(0x2A)? as usize,
        entries: entry_table(file, ne)?,
    };
    let mut segments = Vec::with_capacity(count);
    let mut patches = 0;
    for e in &segments_in_file {
        let mut data = vec![0u8; e.size];
        data[..e.length].copy_from_slice(bytes(file, e.offset, e.length)?);
        if e.flags & 0x100 != 0 {
            relocate(file, e, &mut data, &tables, &mut patches)?;
        }
        segments.push(Segment { data, code: e.flags & 1 == 0 });
    }
    let code = segments.get((cs as usize).wrapping_sub(1)).filter(|s| s.code && (ip as usize) < s.data.len());
    code.ok_or("the NE file has no valid entry point")?;
    let stack = segments.get((ss as usize).wrapping_sub(1)).filter(|s| !s.code).ok_or("the NE file has no stack")?;
    // SP 0 in the automatic data segment: the stack lies behind the static data, the heap above it
    let top = match sp {
        0 if ss == data => (static_size + stack_size as usize).min(stack.data.len()) as u32 & !1,
        0 => stack.data.len() as u32 & !1,
        n => n as u32,
    };
    if top < 64 || top as usize > stack.data.len() {
        return Err("the NE file has no valid stack");
    }
    let heap = match data {
        0 => (0, 0),
        n => {
            let end = segments[n as usize - 1].data.len();
            let start = if ss == data { top as usize } else { static_size };
            (start.next_multiple_of(2).min(end) as u32, end as u32)
        }
    };
    let resources = resources::parse(file, ne)?;
    Ok(Image { segments, entry: (cs, ip), stack: (ss, top), data, heap, stack_size, heap_size, resources })
}

/// The names of the imported modules.
fn modules(file: &[u8], ne: usize) -> Result<Vec<&[u8]>, &'static str> {
    let count = word(file, ne + 0x1E)? as usize;
    if count > 16 {
        return Err("the NE file imports too many modules");
    }
    let references = ne + word(file, ne + 0x28)? as usize;
    let names = ne + word(file, ne + 0x2A)? as usize;
    (0..count).map(|i| counted(file, names + word(file, references + i * 2)? as usize)).collect()
}

/// The entry table: bundles of entry points, a bundle of segment 0 skips unused ordinals, one of 0xFF holds movable
/// segments' entries.
fn entry_table(file: &[u8], ne: usize) -> Result<Vec<Option<(u8, u16)>>, &'static str> {
    let mut at = ne + word(file, ne + 0x04)? as usize;
    let end = at + word(file, ne + 0x06)? as usize;
    let mut entries = Vec::new();
    while at < end {
        let count = bytes(file, at, 1)?[0] as usize;
        if count == 0 {
            break;
        }
        let kind = bytes(file, at + 1, 1)?[0];
        at += 2;
        for _ in 0..count {
            entries.push(match kind {
                0 => None,
                0xFF => {
                    let e = bytes(file, at, 6)?;
                    at += 6;
                    Some((e[3], u16::from_le_bytes([e[4], e[5]])))
                }
                segment => {
                    let offset = word(file, at + 1)?;
                    at += 3;
                    Some((segment, offset))
                }
            });
            if entries.len() > MAX_ENTRIES {
                return Err("the entry table of the NE file is too large");
            }
        }
    }
    Ok(entries)
}

/// The segment (selector) and offset a relocation record refers to.
fn target(file: &[u8], tables: &Tables, flags: u8, first: u16, second: u16) -> Result<(u16, u16), &'static str> {
    let count = tables.segments.len();
    let module = |number: u16| tables.modules.get((number as usize).wrapping_sub(1)).copied().ok_or(BAD);
    match flags & 3 {
        0 => {
            let (number, offset) = match first & 0xFF {
                // a movable segment: through the entry table
                0xFF => {
                    let entry = tables.entries.get((second as usize).wrapping_sub(1)).copied().flatten();
                    let (segment, offset) = entry.ok_or(BAD)?;
                    (segment as usize, offset)
                }
                n => (n as usize, second),
            };
            if number == 0 || number > count {
                return Err(BAD);
            }
            Ok((selector(number), offset))
        }
        1 => api::import(module(first)?, api::Name::Ordinal(second), thunk_selector(count)),
        2 => {
            let name = counted(file, tables.names + second as usize)?;
            api::import(module(first)?, api::Name::Text(name), thunk_selector(count))
        }
        _ => Err(BAD),
    }
}

/// Applies the relocation records behind a segment's data to `data`.
fn relocate(
    file: &[u8],
    entry: &Entry,
    data: &mut [u8],
    tables: &Tables,
    patches: &mut usize,
) -> Result<(), &'static str> {
    let start = entry.offset + entry.length;
    let count = word(file, start)? as usize;
    for i in 0..count {
        let r = bytes(file, start + 2 + i * 8, 8)?;
        let (kind, flags) = (r[0], r[1]);
        // an OS fixup: it turns x87 instructions into emulator calls, which a CPU with an FPU does not need
        if flags & 3 == 3 {
            continue;
        }
        let mut place = u16::from_le_bytes([r[2], r[3]]) as usize;
        let (first, second) = (u16::from_le_bytes([r[4], r[5]]), u16::from_le_bytes([r[6], r[7]]));
        let (segment, offset) = target(file, tables, flags, first, second)?;
        let width = match kind {
            0 => 1,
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
            // a chain continues in the word at the place, whatever the width of what is written
            let cell = data.get_mut(place..place + width.max(2)).ok_or(BAD)?;
            let old = u16::from_le_bytes([cell[0], cell[1]]);
            let added = |value: u16| if additive { value.wrapping_add(old) } else { value };
            match kind {
                0 => cell[0] = added(offset) as u8,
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
