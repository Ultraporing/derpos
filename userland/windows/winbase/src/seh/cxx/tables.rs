//! What the compiler writes about a C++ function with destructors or `try` blocks. A function is divided into states:
//! a table names the state of each instruction, the unwind map says how a state is left (which destructor runs, and
//! which state is outside), and each `try` block covers a range of states. Two formats hold this: `fh3` and `fh4`.
//! The tables are the program's data; every read stays inside its image, and every loop is bounded.

use super::super::image::Image;
use super::{fh3, fh4};

/// More entries than any function has: the tables are damaged.
pub const ENTRY_LIMIT: u32 = 1 << 16;
/// The state outside of everything.
pub const OUTSIDE: i32 = -1;

/// How a state is left.
#[derive(Clone, Copy)]
pub enum Action {
    Nothing,
    /// A piece of the function that destroys something, called with the function's frame.
    Piece(u64),
    /// A destructor (an address) and its object: the distance from the frame.
    Destroy(u64, u32),
    /// The same for an object whose address lies in the frame.
    DestroyAt(u64, u32),
}

#[derive(Clone, Copy)]
pub struct Unwind {
    /// The state outside.
    pub to: i32,
    pub action: Action,
}

/// A `try` block: the states it covers, and those of its `catch` blocks (up to `catch_high`).
#[derive(Clone, Copy)]
pub struct Try {
    pub low: i32,
    pub high: i32,
    pub catch_high: i32,
    pub handlers: u32,
    /// Where the list of `catch` blocks begins (RVA).
    pub list: u64,
}

/// A `catch` block.
#[derive(Clone, Copy)]
pub struct Handler {
    pub adjectives: u32,
    /// The type it takes (RVA); 0 for `...`.
    pub kind: u32,
    /// Where in the frame the exception object goes; 0 for a block that does not name it.
    pub object: u32,
    /// The code (RVA).
    pub code: u32,
    /// Where a block finds the frame of its function, from its own frame (tables 3 only; 4 has it for the function).
    pub parent: u32,
    /// Where the function goes on: if the block returns 0 or 1, that entry (addresses), else what it returns.
    pub next: [u64; 2],
}

impl Handler {
    pub const NONE: Handler = Handler { adjectives: 0, kind: 0, object: 0, code: 0, parent: 0, next: [0; 2] };
}

pub enum Format {
    Three(fh3::Function),
    Four(fh4::Function),
}

pub struct Tables<'a> {
    pub image: &'a Image,
    pub format: Format,
    pub tries: u32,
    /// Only C++ exceptions pass through here with destructors and `catch (...)` (/EHs).
    pub only_cxx: bool,
    pub noexcept: bool,
}

impl Tables<'_> {
    pub fn state_at(&self, pc: u64) -> i32 {
        let rva = pc.wrapping_sub(self.image.base);
        match &self.format {
            Format::Three(f) => f.state_at(self.image, rva),
            Format::Four(f) => f.state_at(self.image, rva),
        }
        .unwrap_or(OUTSIDE)
    }

    pub fn unwind(&self, state: i32) -> Option<Unwind> {
        let state = u32::try_from(state).ok()?;
        match &self.format {
            Format::Three(f) => f.unwind(self.image, state),
            Format::Four(f) => f.unwind(self.image, state),
        }
    }

    /// Calls `see` with each `try` block, the inner ones first, and its `catch` blocks in order until it returns Some.
    pub fn find<T>(&self, mut see: impl FnMut(&Try, &Handler) -> Option<T>) -> Option<T> {
        let mut at = 0;
        for index in 0..self.tries.min(ENTRY_LIMIT) {
            let block = match &self.format {
                Format::Three(f) => f.block(self.image, index)?,
                Format::Four(f) => f.block(self.image, &mut at)?,
            };
            let mut place = block.list;
            for _ in 0..block.handlers.min(ENTRY_LIMIT) {
                let handler = match &self.format {
                    Format::Three(_) => fh3::handler(self.image, &mut place)?,
                    Format::Four(f) => f.handler(self.image, &mut place)?,
                };
                if let Some(found) = see(&block, &handler) {
                    return Some(found);
                }
            }
        }
        None
    }
}
