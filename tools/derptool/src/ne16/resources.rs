//! The resources of the test programs: the NE resource table and the 16 bit menu, dialog and string templates.

use super::Program;

pub const MENU: u16 = 4;
pub const DIALOG: u16 = 5;
pub const STRING: u16 = 6;
pub const ACCELERATORS: u16 = 9;
pub const RCDATA: u16 = 10;
/// Stands for the type named `ZDATA`.
pub const NAMED: u16 = 0;
/// Sector size of the resource table: 16 bytes.
const SHIFT: u16 = 4;
/// Bytes of one type with one resource.
const RECORD: usize = 20;

/// Where the name record of resource `i` of the table at `table` starts: its data's place is the first word.
pub fn record(table: usize, i: usize) -> usize {
    table + 2 + i * RECORD + 8
}

impl Program {
    /// Appends the resource table (empty without resources); the data's places are filled in by `resource_data`.
    pub(super) fn resource_table(&self, out: &mut Vec<u8>) -> usize {
        let start = out.len();
        if self.resources.is_empty() {
            return start;
        }
        out.extend_from_slice(&SHIFT.to_le_bytes());
        // the name of the one named type follows the table
        let name = 2 + self.resources.len() * RECORD + 2;
        for (kind, id, _) in &self.resources {
            let kind = if *kind == NAMED { name as u16 } else { 0x8000 | kind };
            for value in [kind, 1, 0, 0, 0, 0, 0x30, 0x8000 | id, 0, 0] {
                out.extend_from_slice(&value.to_le_bytes());
            }
        }
        out.extend_from_slice(&[0, 0]);
        out.extend_from_slice(b"\x05ZDATA");
        start
    }

    pub(super) fn resource_data(&self, out: &mut Vec<u8>, table: usize) {
        for (i, (_, _, data)) in self.resources.iter().enumerate() {
            out.resize(out.len().next_multiple_of(16), 0);
            let sector = (out.len() >> SHIFT) as u16;
            let length = (data.len().next_multiple_of(16) >> SHIFT) as u16;
            let record = record(table, i);
            out[record..record + 2].copy_from_slice(&sector.to_le_bytes());
            out[record + 2..record + 4].copy_from_slice(&length.to_le_bytes());
            out.extend_from_slice(data);
            out.resize(out.len().next_multiple_of(16), 0);
        }
    }
}

/// A menu with one popup `&File`: "&Open dialog" (101) and "E&xit" (102).
pub fn menu() -> Vec<u8> {
    let mut m = vec![0u8; 4];
    let item = |m: &mut Vec<u8>, flags: u16, id: Option<u16>, text: &str| {
        m.extend_from_slice(&flags.to_le_bytes());
        if let Some(id) = id {
            m.extend_from_slice(&id.to_le_bytes());
        }
        m.extend_from_slice(text.as_bytes());
        m.push(0);
    };
    item(&mut m, 0x90, None, "&File"); // MF_POPUP | MF_END
    item(&mut m, 0, Some(101), "&Open dialog");
    item(&mut m, 0x80, Some(102), "E&xit");
    m
}

/// A string table block: the strings of the ids 16 to 31, of which 17 is "sixteen".
pub fn strings() -> Vec<u8> {
    let mut block = vec![0u8];
    block.push(7);
    block.extend_from_slice(b"sixteen");
    block.resize(block.len() + 14, 0);
    block
}

/// A control of a dialog template: place in dialog units, id, style, class (80h button to 83h list box) and text.
pub type Control<'a> = ([u16; 4], u16, u32, u8, &'a str);

/// A dialog template with a system menu, a caption and a font.
pub fn dialog(title: &str, size: (u16, u16), controls: &[Control]) -> Vec<u8> {
    // WS_POPUP | WS_CAPTION | WS_SYSMENU | DS_SETFONT
    let mut d = 0x80C8_0040u32.to_le_bytes().to_vec();
    d.push(controls.len() as u8);
    for value in [10, 10, size.0, size.1] {
        d.extend_from_slice(&value.to_le_bytes());
    }
    d.extend_from_slice(&[0, 0]); // no menu, the dialog class
    d.extend_from_slice(title.as_bytes());
    d.extend_from_slice(&[0, 8, 0]);
    d.extend_from_slice(b"MS Sans Serif\0");
    for (place, id, style, class, text) in controls {
        for value in place.iter().chain([id]) {
            d.extend_from_slice(&value.to_le_bytes());
        }
        d.extend_from_slice(&style.to_le_bytes());
        d.push(*class);
        d.extend_from_slice(text.as_bytes());
        d.extend_from_slice(&[0, 0]);
    }
    d
}
