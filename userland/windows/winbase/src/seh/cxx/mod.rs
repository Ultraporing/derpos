//! C++ exceptions: `_CxxThrowException`, and the language handlers `__CxxFrameHandler3` and `__CxxFrameHandler4`,
//! which Microsoft's compiler names for functions with `try` blocks or destructors (Rust uses the first for panics).
//! A program with a runtime DLL of its own beside it, or in the installed Windows, uses that one instead.

mod catch;
mod fh3;
mod fh4;
mod object;
mod runtime;
mod tables;

pub use catch::Active;

use super::context::Context;
use super::dispatch::{
    Dispatcher, EXCEPTION_EXIT_UNWIND, EXCEPTION_NONCONTINUABLE, EXCEPTION_TARGET_UNWIND, EXCEPTION_UNWINDING, Record,
    STATUS_UNWIND_CONSOLIDATE, unwind,
};
use super::image::Image;
use super::thread::state;
use super::unwind::primary;
use catch::{Block, guarded};
use object::{Thrown, is_cxx};
use tables::{Action, ENTRY_LIMIT, Format, OUTSIDE, Tables};

const CXX_EXCEPTION: u32 = 0xE06D_7363;
/// The first argument of a C++ exception: the version of its layout.
const MAGIC: core::ops::RangeInclusive<u64> = 0x1993_0520..=0x1993_0522;
const CONTINUE_SEARCH: i32 = 1;

/// The function (or the `catch` block of one, which has a frame of its own) whose handler is called.
struct Place<'a> {
    tables: Tables<'a>,
    /// The frame that holds the variables: the function's, also for a `catch` block.
    frame: u64,
    state: i32,
    /// For a `catch` block with the function's tables: the states of the `try` block and its `catch` blocks.
    inside: Option<(i32, i32)>,
}

impl<'a> Place<'a> {
    fn new(image: &'a Image, tables: Tables<'a>, frame: u64, dispatch: &Dispatcher) -> Option<Place<'a>> {
        let mut place = Place { state: tables.state_at(dispatch.control_pc), frame, inside: None, tables };
        let parent = match &place.tables.format {
            Format::Four(function) => function.parent,
            Format::Three(_) => {
                let entry = image.function_in(dispatch.function.checked_sub(image.base)?)?;
                let begin = primary(image, entry)?.begin;
                let found = place.tables.find(|block, handler| {
                    (handler.code == begin).then_some((handler.parent, (block.high, block.catch_high)))
                });
                place.inside = found.map(|(_, states)| states);
                found.map(|(parent, _)| parent)
            }
        };
        if let Some(parent) = parent {
            place.frame = unsafe { ((frame + u64::from(parent)) as *const u64).read_unaligned() };
        }
        // a catch block of this frame runs: its try block is over, whatever the address says
        if let Some(block) = Block::running(unsafe { (*state()).resumed }) {
            place.state = block.state();
        }
        Some(place)
    }

    /// Leaves the states down to `stop`: runs the destructors.
    fn leave_to(&self, stop: i32) {
        let mut state = self.state;
        for _ in 0..ENTRY_LIMIT {
            if state <= stop {
                return;
            }
            let Some(step) = self.tables.unwind(state) else { return };
            state = step.to;
            unsafe {
                match step.action {
                    Action::Nothing => {}
                    Action::Piece(code) => guarded(code, 0, self.frame, 0),
                    Action::Destroy(code, object) => guarded(code, self.frame + u64::from(object), 0, 0),
                    Action::DestroyAt(code, object) => {
                        let object = ((self.frame + u64::from(object)) as *const u64).read_unaligned();
                        guarded(code, object, 0, 0);
                    }
                }
            }
        }
    }

    /// The first `catch` block that takes the exception; the object is in its variable then.
    fn catch(&self, record: &Record) -> Option<Block> {
        let thrown = Thrown::of(record);
        // `throw` without an object is resolved when it is thrown; what is left of that kind is no C++ exception
        self.tables.find(|block, handler| {
            let covered = (block.low..=block.high).contains(&self.state)
                && self.inside.is_none_or(|(high, last)| block.low > high && block.high <= last);
            if !covered {
                return None;
            }
            match &thrown {
                Some(thrown) => {
                    let view = thrown.matching(self.tables.image, handler)?;
                    thrown.store(&view, handler, self.frame);
                }
                None if handler.kind != 0 || handler.adjectives & catch::ONLY_CXX != 0 => return None,
                None => {}
            }
            let after = self.tables.unwind(block.low).map_or(OUTSIDE, |outside| outside.to);
            Some(Block::new(self.tables.image, self.frame, block.low, after, handler))
        })
    }
}

unsafe fn handle(
    tables: Option<Tables>,
    image: &Image,
    record: *mut Record,
    frame: u64,
    context: *mut Context,
    dispatch: &mut Dispatcher,
) -> i32 {
    let thrown = unsafe { &*record };
    let Some(tables) = tables else { return CONTINUE_SEARCH };
    if tables.only_cxx && !matches!(thrown.code, CXX_EXCEPTION | STATUS_UNWIND_CONSOLIDATE) {
        return CONTINUE_SEARCH;
    }
    let (only_search, tries, noexcept) =
        (thrown.flags & (EXCEPTION_UNWINDING | EXCEPTION_EXIT_UNWIND) == 0, tables.tries, tables.noexcept);
    if only_search && tries == 0 && !noexcept {
        return CONTINUE_SEARCH;
    }
    let Some(place) = Place::new(image, tables, frame, dispatch) else { return CONTINUE_SEARCH };
    if !only_search {
        let stop = if thrown.flags & EXCEPTION_TARGET_UNWIND == 0 {
            place.inside.map_or(OUTSIDE, |(high, _)| high)
        } else if thrown.code == STATUS_UNWIND_CONSOLIDATE {
            thrown.information[3] as i32
        } else {
            place.tables.state_at(dispatch.target_ip)
        };
        place.leave_to(stop);
        return CONTINUE_SEARCH;
    }
    if let Some(block) = place.catch(thrown) {
        let mut consolidate = Record::new(STATUS_UNWIND_CONSOLIDATE, EXCEPTION_NONCONTINUABLE, dispatch.control_pc);
        block.fill(&mut consolidate, record, context);
        // unwinding changes the context it starts from; the walk of the first pass is over, so its copy can go
        unsafe { dispatch.context.write(context.read()) };
        unwind(frame, dispatch.control_pc, &mut consolidate, 0, dispatch.context);
    }
    if noexcept && is_cxx(thrown) {
        runtime::terminate();
    }
    CONTINUE_SEARCH
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn __CxxFrameHandler3(
    record: *mut Record,
    frame: u64,
    context: *mut Context,
    dispatch: *mut Dispatcher,
) -> i32 {
    let dispatch = unsafe { &mut *dispatch };
    let Some(image) = Image::at(dispatch.image_base) else { return CONTINUE_SEARCH };
    unsafe { handle(fh3::read(&image, dispatch.handler_data), &image, record, frame, context, dispatch) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn __CxxFrameHandler4(
    record: *mut Record,
    frame: u64,
    context: *mut Context,
    dispatch: *mut Dispatcher,
) -> i32 {
    let dispatch = unsafe { &mut *dispatch };
    let Some(image) = Image::at(dispatch.image_base) else { return CONTINUE_SEARCH };
    let entry = dispatch.function.checked_sub(image.base).and_then(|rva| image.function_in(rva));
    let tables = entry.and_then(|entry| fh4::read(&image, dispatch.handler_data, entry.begin));
    unsafe { handle(tables, &image, record, frame, context, dispatch) }
}
