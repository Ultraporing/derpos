//! The resources of an NE file are copied out of the (hostile) file when it is loaded, with bounds on their number and
//! size: those the kernel reads itself first (menus, dialog templates, string tables, accelerators), then the others.
//! `LoadString`, `FindResource` and `LoadResource` and the lookup by name are here.

use super::api::{Call, Far, Function, function};
use super::{image, memory};
use alloc::vec::Vec;

pub(super) const API: &[Function] = &[
    function("USER", 176, "LOADSTRING", 10, load_string),
    function("KERNEL", 60, "FINDRESOURCE", 10, find_resource),
    function("KERNEL", 61, "LOADRESOURCE", 4, load_resource),
    // a resource is a global block once it is loaded
    function("KERNEL", 62, "LOCKRESOURCE", 2, memory::global_lock),
    function("KERNEL", 63, "FREERESOURCE", 2, memory::global_free),
    function("KERNEL", 65, "SIZEOFRESOURCE", 4, size_of_resource),
];

pub const MENU: u16 = 4;
pub const DIALOG: u16 = 5;
pub const STRING: u16 = 6;
pub const ACCELERATORS: u16 = 9;

/// What is kept of a program's resources.
const COUNT: usize = 1024;
const BYTES: usize = 1024 * 1024;
/// Resource handles of `FindResource` and `LoadAccelerators` are `FOUND + n`.
const FOUND: u16 = 0x3000;

/// A resource is named by a number or a string.
#[derive(PartialEq)]
pub enum Name {
    Number(u16),
    Text(Vec<u8>),
}

pub struct Resource {
    kind: Name,
    name: Name,
    data: Vec<u8>,
    /// The LDT index of the global block `LoadResource` has copied it to; 0 for none.
    pub block: usize,
}

fn word(file: &[u8], at: usize) -> Option<u16> {
    let b = file.get(at..at.checked_add(2)?)?;
    Some(u16::from_le_bytes([b[0], b[1]]))
}

/// The resources of the resource table of the NE header at `ne`. A program still runs with a damaged or overfull table:
/// an entry that is bad or beyond the limits is left out, and the table ends where the file does.
pub fn parse(file: &[u8], ne: usize) -> Vec<Resource> {
    let mut resources = Vec::new();
    let mut bytes = 0;
    for own in [true, false] {
        let _ = read_table(file, ne, own, &mut bytes, &mut resources);
    }
    resources
}

/// Adds the entries of the kinds the kernel reads itself (`own`), or of all others, to `resources`; None where the
/// table itself cannot be read any further.
fn read_table(file: &[u8], ne: usize, own: bool, bytes: &mut usize, resources: &mut Vec<Resource>) -> Option<()> {
    let table = ne + word(file, ne + 0x24)? as usize;
    // the table ends where the resident names start: a program without resources has them at the same place
    if word(file, ne + 0x26)? as usize + ne <= table {
        return Some(());
    }
    let shift = word(file, table).filter(|&s| s <= 15)?;
    let (mut at, mut entries) = (table + 2, 0);
    loop {
        let kind = word(file, at)?;
        if kind == 0 {
            return Some(());
        }
        let count = word(file, at + 2)? as usize;
        at += 8;
        let used = kind & 0x8000 != 0 && matches!(kind & 0x7FFF, MENU | DIALOG | STRING | ACCELERATORS);
        for _ in 0..count {
            // a table of many large counts is not walked forever
            entries += 1;
            if entries > 4 * COUNT {
                return None;
            }
            let offset = (word(file, at)? as usize) << shift;
            let length = (word(file, at + 2)? as usize) << shift;
            let id = word(file, at + 6)?;
            at += 12;
            if used != own || resources.len() >= COUNT || *bytes + length > BYTES {
                continue;
            }
            let (Some(data), Some(kind), Some(name)) =
                (file.get(offset..offset + length), name_of(file, table, kind), name_of(file, table, id))
            else {
                continue;
            };
            *bytes += length;
            resources.push(Resource { kind, name, data: data.to_vec(), block: 0 });
        }
    }
}

/// The name of an entry: a number, or a string with a length byte in the table.
fn name_of(file: &[u8], table: usize, id: u16) -> Option<Name> {
    if id & 0x8000 != 0 {
        return Some(Name::Number(id & 0x7FFF));
    }
    let start = table + id as usize;
    let length = *file.get(start)? as usize;
    Some(Name::Text(file.get(start + 1..start + 1 + length)?.to_ascii_lowercase()))
}

/// The name a far pointer of the program stands for: a number in the offset (`MAKEINTRESOURCE`), "#12" or a string.
pub fn name_at(call: &mut Call, at: Far) -> Option<Name> {
    if at.segment == 0 {
        return Some(Name::Number(at.offset));
    }
    let text = call.string(at)?.to_ascii_lowercase();
    let number = text.strip_prefix(b"#").and_then(|n| core::str::from_utf8(n).ok()?.parse().ok());
    Some(number.map_or(Name::Text(text), Name::Number))
}

/// A copy of the data of a resource of the program.
pub fn find(call: &Call, kind: u16, name: &Name) -> Option<Vec<u8>> {
    let win16 = call.process.win16.as_ref()?;
    let kind = Name::Number(kind);
    win16.resources.iter().find(|r| r.kind == kind && r.name == *name).map(|r| r.data.clone())
}

/// The handle of the resource of this kind and name; 0 if there is none.
pub fn handle_of(call: &Call, kind: &Name, name: &Name) -> u16 {
    let found =
        call.process.win16.as_ref().and_then(|w| w.resources.iter().position(|r| r.kind == *kind && r.name == *name));
    found.map_or(0, |n| FOUND + n as u16)
}

/// The resource of a handle.
pub fn by_handle<'a>(call: &'a Call, handle: u16) -> Option<&'a Resource> {
    call.process.win16.as_ref()?.resources.get(handle.checked_sub(FOUND)? as usize)
}

impl Resource {
    pub fn data(&self) -> &[u8] {
        &self.data
    }
}

/// FindResource(instance, name, type)
fn find_resource(call: &mut Call) -> Option<u32> {
    let (kind, name) = (call.far(0)?, call.far(4)?);
    let (kind, name) = (name_at(call, kind)?, name_at(call, name)?);
    Some(handle_of(call, &kind, &name) as u32)
}

/// LoadResource(instance, resource): the block it is in, made on the first call; 0 if there is no room for it.
fn load_resource(call: &mut Call) -> Option<u32> {
    let handle = call.word(0)?;
    let Some(resource) = by_handle(call, handle) else { return Some(0) };
    let (block, length) = (resource.block, resource.data.len());
    let global = |index: usize| (image::selector(index) & !1) as u32;
    if block != 0 {
        return Some(global(block));
    }
    if length > 0x1_0000 {
        return Some(0);
    }
    let data = resource.data.clone();
    let Some(index) = call.process.add_segment(length, false) else { return Some(0) };
    let win16 = call.process.win16.as_mut()?;
    win16.globals.insert(index);
    win16.resources.get_mut((handle - FOUND) as usize)?.block = index;
    call.write(Far { segment: image::selector(index), offset: 0 }, &data)?;
    Some(global(index))
}

fn size_of_resource(call: &mut Call) -> Option<u32> {
    let handle = call.word(0)?;
    Some(by_handle(call, handle).map_or(0, |r| r.data.len() as u32))
}

/// The string `number` (0 to 15) of a string table block: sixteen strings with a length byte.
fn string_of(block: &[u8], number: usize) -> Option<&[u8]> {
    let mut at = 0;
    for _ in 0..number {
        at += 1 + *block.get(at)? as usize;
    }
    let length = *block.get(at)? as usize;
    block.get(at + 1..at + 1 + length)
}

/// LoadString(instance, id, buffer, size): the length of what was copied, 0 if there is no such string.
fn load_string(call: &mut Call) -> Option<u32> {
    let (size, buffer, id) = (call.word(0)? as usize, call.far(2)?, call.word(6)?);
    if size == 0 {
        return Some(0);
    }
    let block = find(call, STRING, &Name::Number((id >> 4) + 1));
    let text = block.as_deref().and_then(|b| string_of(b, (id & 15) as usize)).unwrap_or_default();
    let mut text = text[..text.len().min(size - 1)].to_vec();
    let length = text.len() as u32;
    text.push(0);
    call.write(buffer, &text)?;
    Some(length)
}
