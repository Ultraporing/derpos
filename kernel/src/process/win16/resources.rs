//! The resources of an NE file: menus, dialog templates and string tables are copied out of the (hostile) file when it
//! is loaded, with bounds on their number and size. `LoadString` and the lookup by name are here.

use super::api::{Call, Far, Function, function};
use alloc::vec::Vec;

pub(super) const API: &[Function] = &[function("USER", 176, "LOADSTRING", 10, load_string)];

pub const MENU: u16 = 4;
pub const DIALOG: u16 = 5;
pub const STRING: u16 = 6;

/// What is kept of a program's resources.
const COUNT: usize = 256;
const BYTES: usize = 256 * 1024;
const BAD: &str = "damaged NE file";

/// A resource is named by a number or a string.
#[derive(PartialEq)]
pub enum Name {
    Number(u16),
    Text(Vec<u8>),
}

pub struct Resource {
    kind: u16,
    name: Name,
    data: Vec<u8>,
}

fn word(file: &[u8], at: usize) -> Result<u16, &'static str> {
    let b = at.checked_add(2).and_then(|end| file.get(at..end)).ok_or(BAD)?;
    Ok(u16::from_le_bytes([b[0], b[1]]))
}

/// The menus, dialogs and string tables of the resource table of the NE header at `ne`.
pub fn parse(file: &[u8], ne: usize) -> Result<Vec<Resource>, &'static str> {
    let table = ne + word(file, ne + 0x24)? as usize;
    // the table ends where the resident names start: a program without resources has them at the same place
    let mut resources = Vec::new();
    if word(file, ne + 0x26)? as usize + ne <= table {
        return Ok(resources);
    }
    let shift = word(file, table)?;
    if shift > 15 {
        return Err(BAD);
    }
    let (mut at, mut bytes, mut seen) = (table + 2, 0, 0);
    loop {
        let kind = word(file, at)?;
        if kind == 0 {
            return Ok(resources);
        }
        let count = word(file, at + 2)? as usize;
        at += 8;
        for _ in 0..count {
            seen += 1;
            if seen > COUNT {
                return Err("too many resources in the NE file");
            }
            let offset = (word(file, at)? as usize) << shift;
            let length = (word(file, at + 2)? as usize) << shift;
            let id = word(file, at + 6)?;
            at += 12;
            // only the kinds used here, named by number (as compilers write the predefined ones)
            if kind & 0x8000 == 0 || !matches!(kind & 0x7FFF, MENU | DIALOG | STRING) {
                continue;
            }
            bytes += length;
            if bytes > BYTES {
                return Err("the resources of the NE file are too large");
            }
            let data = offset.checked_add(length).and_then(|end| file.get(offset..end)).ok_or(BAD)?.to_vec();
            let name = match id & 0x8000 {
                0 => {
                    let start = table + id as usize;
                    let length = *file.get(start).ok_or(BAD)? as usize;
                    Name::Text(file.get(start + 1..start + 1 + length).ok_or(BAD)?.to_ascii_lowercase())
                }
                _ => Name::Number(id & 0x7FFF),
            };
            resources.push(Resource { kind: kind & 0x7FFF, name, data });
        }
    }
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
    win16.resources.iter().find(|r| r.kind == kind && r.name == *name).map(|r| r.data.clone())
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
