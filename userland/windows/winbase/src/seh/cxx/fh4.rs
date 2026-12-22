//! The compressed tables of `__CxxFrameHandler4`: numbers of one to five bytes, and only the fields that are needed.
//! Each `catch` block has tables of its own, with states that count from 0 again.

use super::super::image::Image;
use super::tables::{Action, ENTRY_LIMIT, Format, Handler, OUTSIDE, Tables, Try, Unwind};

// the bits of the first byte of FuncInfo4
const IS_CATCH: u8 = 1;
const IS_SEPARATED: u8 = 2;
const HAS_BLOCK_FLAGS: u8 = 4;
const HAS_UNWIND_MAP: u8 = 8;
const HAS_TRY_MAP: u8 = 0x10;
const ONLY_CXX: u8 = 0x20;
const NOEXCEPT: u8 = 0x40;

// the bits of the first byte of a handler
const HAS_ADJECTIVES: u8 = 1;
const HAS_KIND: u8 = 2;
const HAS_OBJECT: u8 = 4;
const NEXT_IS_RVA: u8 = 8;

pub struct Function {
    /// Where the function begins (RVA): the distances in the tables count from there.
    begin: u32,
    unwind_map: u32,
    try_map: u32,
    place_map: u32,
    /// For a `catch` block: where it finds the frame of its function, from its own frame.
    pub parent: Option<u32>,
}

/// A place in the compressed data.
struct Reader<'a> {
    image: &'a Image,
    at: u64,
}

impl Reader<'_> {
    fn byte(&mut self) -> Option<u8> {
        let value = self.image.byte(self.at)?;
        self.at += 1;
        Some(value)
    }

    /// Four bytes as they are: an RVA.
    fn plain(&mut self) -> Option<u32> {
        let value = self.image.dword(self.at)?;
        self.at += 4;
        Some(value)
    }

    /// A number whose low bits say how long it is: 0, 01, 011 and 0111 for one to four bytes, 1111 for four bytes more.
    fn number(&mut self) -> Option<u32> {
        let first = self.byte()?;
        let more = (first & 15).trailing_ones();
        if more == 4 {
            return self.plain();
        }
        let mut value = u32::from(first);
        for i in 1..=more {
            value |= u32::from(self.byte()?) << (8 * i);
        }
        Some(value >> (more + 1))
    }
}

/// The tables of the function with the entry `begin` (RVA) whose handler data lies at `data` (an address).
pub fn read(image: &Image, data: u64, begin: u32) -> Option<Tables<'_>> {
    let mut from = Reader { image, at: u64::from(image.dword(data.checked_sub(image.base)?)?) };
    let header = from.byte()?;
    let has = |bit: u8| header & bit != 0;
    if has(HAS_BLOCK_FLAGS) {
        from.number()?;
    }
    let unwind_map = if has(HAS_UNWIND_MAP) { from.plain()? } else { 0 };
    let try_map = if has(HAS_TRY_MAP) { from.plain()? } else { 0 };
    let mut place_map = from.plain()?;
    if has(IS_SEPARATED) {
        // the function lies in several parts, each with its own list of places
        let mut parts = Reader { image, at: u64::from(place_map) };
        let count = parts.number()?.min(ENTRY_LIMIT);
        place_map = (0..count)
            .find_map(|_| {
                let (part, map) = (parts.plain()?, parts.plain()?);
                (part == begin).then_some(map)
            })
            .unwrap_or(0);
    }
    let parent = if has(IS_CATCH) { Some(from.number()?) } else { None };
    let tries = if try_map == 0 { 0 } else { Reader { image, at: u64::from(try_map) }.number()? };
    Some(Tables {
        image,
        format: Format::Four(Function { begin, unwind_map, try_map, place_map, parent }),
        tries,
        only_cxx: has(ONLY_CXX),
        noexcept: has(NOEXCEPT),
    })
}

/// An entry of the unwind map: how far before it the entry of the state outside lies, and the action.
fn unwind_entry(from: &mut Reader) -> Option<(u32, Action)> {
    let head = from.number()?;
    let mut code = || from.plain().map(|rva| from.image.base + u64::from(rva));
    let action = match head & 3 {
        0 => Action::Nothing,
        3 => Action::Piece(code()?),
        kind => {
            let (code, object) = (code()?, from.number()?);
            if kind == 1 { Action::Destroy(code, object) } else { Action::DestroyAt(code, object) }
        }
    };
    Some((head >> 2, action))
}

impl Function {
    pub fn state_at(&self, image: &Image, rva: u64) -> Option<i32> {
        if self.place_map == 0 {
            return None;
        }
        let mut from = Reader { image, at: u64::from(self.place_map) };
        let (mut place, mut state) = (u64::from(self.begin), OUTSIDE);
        for _ in 0..from.number()?.min(ENTRY_LIMIT) {
            place += u64::from(from.number()?);
            if rva < place {
                break;
            }
            state = from.number()? as i32 - 1;
        }
        Some(state)
    }

    pub fn unwind(&self, image: &Image, state: u32) -> Option<Unwind> {
        if self.unwind_map == 0 {
            return None;
        }
        let start = || {
            let mut from = Reader { image, at: u64::from(self.unwind_map) };
            from.number().map(|count| (from, count.min(ENTRY_LIMIT)))
        };
        let (mut from, count) = start()?;
        if state >= count {
            return None;
        }
        for _ in 0..state {
            unwind_entry(&mut from)?;
        }
        let here = from.at;
        let (back, action) = unwind_entry(&mut from)?;
        // the entry of the state outside, or a place before the first one for none
        let outside = here.checked_sub(u64::from(back))?;
        let (mut from, _) = start()?;
        let mut to = OUTSIDE;
        for index in 0..state {
            if from.at == outside {
                to = index as i32;
                break;
            }
            unwind_entry(&mut from)?;
        }
        Some(Unwind { to, action })
    }

    /// The next `try` block; `at` is where it lies, 0 for the first.
    pub fn block(&self, image: &Image, at: &mut u64) -> Option<Try> {
        let mut from = Reader { image, at: *at };
        if *at == 0 {
            from.at = u64::from(self.try_map);
            from.number()?;
        }
        let (low, high, catch_high) = (from.number()? as i32, from.number()? as i32, from.number()? as i32);
        let mut list = Reader { image, at: u64::from(from.plain()?) };
        *at = from.at;
        Some(Try { low, high, catch_high, handlers: list.number()?, list: list.at })
    }

    pub fn handler(&self, image: &Image, at: &mut u64) -> Option<Handler> {
        let mut from = Reader { image, at: *at };
        let header = from.byte()?;
        let mut found = Handler::NONE;
        if header & HAS_ADJECTIVES != 0 {
            found.adjectives = from.number()?;
        }
        if header & HAS_KIND != 0 {
            found.kind = from.plain()?;
        }
        if header & HAS_OBJECT != 0 {
            found.object = from.number()?;
        }
        found.code = from.plain()?;
        for next in found.next.iter_mut().take(usize::from(header >> 4 & 3)) {
            let place = if header & NEXT_IS_RVA != 0 {
                u64::from(from.plain()?)
            } else {
                u64::from(self.begin) + u64::from(from.number()?)
            };
            *next = image.base + place;
        }
        *at = from.at;
        Some(found)
    }
}
