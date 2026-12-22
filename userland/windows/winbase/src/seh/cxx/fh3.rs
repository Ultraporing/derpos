//! The tables of `__CxxFrameHandler3` (and its older versions): records of 32 bit words. A function and its `catch`
//! blocks share them.

use super::super::image::Image;
use super::tables::{Action, Format, Handler, OUTSIDE, Tables, Try, Unwind};

/// FuncInfo begins with a number that names the version, below three bits of flags.
const MAGIC: core::ops::RangeInclusive<u32> = 0x1993_0520..=0x1993_0522;
/// The version from which on the flags word exists.
const HAS_FLAGS: u32 = 0x1993_0522;
const ONLY_CXX: u32 = 1;
const NOEXCEPT: u32 = 4;

pub struct Function {
    states: u32,
    unwind_map: u32,
    try_map: u32,
    places: u32,
    place_map: u32,
}

/// The tables of the function whose handler data lies at `data` (an address).
pub fn read(image: &Image, data: u64) -> Option<Tables<'_>> {
    let info = u64::from(image.dword(data.checked_sub(image.base)?)?);
    let word = |n: u64| image.dword(info + n * 4);
    let magic = word(0)? & 0x1FFF_FFFF;
    if !MAGIC.contains(&magic) {
        return None;
    }
    let flags = if magic >= HAS_FLAGS { word(9)? } else { 0 };
    let function =
        Function { states: word(1)?, unwind_map: word(2)?, try_map: word(4)?, places: word(5)?, place_map: word(6)? };
    Some(Tables {
        image,
        format: Format::Three(function),
        tries: word(3)?,
        only_cxx: flags & ONLY_CXX != 0,
        noexcept: flags & NOEXCEPT != 0,
    })
}

/// Word `field` of entry `index` of a table with entries of `size` words.
fn entry(image: &Image, table: u32, size: u64, index: u32, field: u64) -> Option<u32> {
    image.dword(u64::from(table) + (u64::from(index) * size + field) * 4)
}

impl Function {
    pub fn state_at(&self, image: &Image, rva: u64) -> Option<i32> {
        // the last entry that begins at or before the address
        let (mut low, mut high) = (0, self.places);
        while low < high {
            let middle = low + (high - low) / 2;
            if u64::from(entry(image, self.place_map, 2, middle, 0)?) <= rva {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
        if low == 0 { Some(OUTSIDE) } else { entry(image, self.place_map, 2, low - 1, 1).map(|s| s as i32) }
    }

    pub fn unwind(&self, image: &Image, state: u32) -> Option<Unwind> {
        if state >= self.states {
            return None;
        }
        let code = entry(image, self.unwind_map, 2, state, 1)?;
        let action = if code == 0 { Action::Nothing } else { Action::Piece(image.base + u64::from(code)) };
        Some(Unwind { to: entry(image, self.unwind_map, 2, state, 0)? as i32, action })
    }

    pub fn block(&self, image: &Image, index: u32) -> Option<Try> {
        let word = |field| entry(image, self.try_map, 5, index, field);
        Some(Try {
            low: word(0)? as i32,
            high: word(1)? as i32,
            catch_high: word(2)? as i32,
            handlers: word(3)?,
            list: u64::from(word(4)?),
        })
    }
}

pub fn handler(image: &Image, at: &mut u64) -> Option<Handler> {
    let word = |n: u64| image.dword(*at + n * 4);
    let found = Handler {
        adjectives: word(0)?,
        kind: word(1)?,
        object: word(2)?,
        code: word(3)?,
        parent: word(4)?,
        next: [0; 2],
    };
    *at += 20;
    Some(found)
}
