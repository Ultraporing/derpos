//! Running a `catch` block. The unwinder calls `cxx_catch` on the stack below the exception object, when the frames
//! between are unwound; the object ends when the block does, unless the block throws it again.

use core::arch::global_asm;
use core::ptr::null_mut;

use super::super::context::Context;
use super::super::dispatch::{
    Dispatcher, EXCEPTION_EXIT_UNWIND, EXCEPTION_UNWINDING, Record, STATUS_UNWIND_CONSOLIDATE,
};
use super::super::image::Image;
use super::super::thread::state;
use super::object::{Thrown, is_cxx};
use super::tables::Handler;
use super::{CONTINUE_SEARCH, runtime};

/// The adjective of a `catch (...)` that does not take structured exceptions.
pub const ONLY_CXX: u32 = 0x40;

/// The `catch` block that is to run, as it travels in the record of the unwind. The layout begins like Windows' does.
#[derive(Clone, Copy)]
pub struct Block([u64; 15]);

const FRAME: usize = 1;
const CODE: usize = 2;
const TARGET_STATE: usize = 3;
const CONTEXT: usize = 4;
const RECORD: usize = 5;
const NEXT: usize = 6;
const AFTER: usize = 8;

impl Block {
    pub fn new(image: &Image, frame: u64, target: i32, after: i32, handler: &Handler) -> Block {
        let mut words = [0; 15];
        words[0] = cxx_catch as *const () as u64;
        words[FRAME] = frame;
        words[CODE] = image.base + u64::from(handler.code);
        words[TARGET_STATE] = target as u32 as u64;
        [words[NEXT], words[NEXT + 1]] = handler.next;
        words[AFTER] = after as u32 as u64;
        Block(words)
    }

    /// Makes `unwind` the record of the unwind to the block, for the exception `record`.
    pub fn fill(mut self, unwind: &mut Record, record: *mut Record, context: *mut Context) {
        (self.0[RECORD], self.0[CONTEXT]) = (record as u64, context as u64);
        (unwind.count, unwind.information) = (15, self.0);
    }

    /// The block of an unwind whose record this is, if it is one of this module's.
    pub fn running(record: *mut Record) -> Option<Block> {
        let record = unsafe { record.as_ref() }?;
        let own = record.code == STATUS_UNWIND_CONSOLIDATE && record.information[0] == cxx_catch as *const () as u64;
        own.then_some(Block(record.information))
    }

    /// The state the function is in while the block runs, for exceptions that leave the block.
    pub fn state(&self) -> i32 {
        self.0[AFTER] as i32
    }

    fn exception(&self) -> *mut Record {
        self.0[RECORD] as *mut Record
    }
}

/// A `catch` block that runs, in the stack frame of `cxx_catch`, and what was there before it.
#[repr(C)]
pub struct Active {
    record: *mut Record,
    around: *mut Active,
    outer_record: *mut Record,
    outer_context: *mut u8,
}

// cxx_catch(record of the unwind): runs the block; returns where the function goes on. If an exception leaves the
// block, the handler `cxx_catch_left` tidies up.
// cxx_guarded(function, a, b, c): calls function(a, b, c); a C++ exception must not come out of it.
global_asm!(
    ".text",
    ".globl cxx_catch",
    ".seh_proc cxx_catch",
    "cxx_catch:",
    "sub rsp, 0x58",
    ".seh_stackalloc 0x58",
    ".seh_handler {left}, @unwind",
    ".seh_endprologue",
    "mov [rsp + 0x20], rcx",
    "lea rdx, [rsp + 0x30]",
    "call {enter}",
    "mov r8, [rsp + 0x20]",
    "mov rcx, [r8 + 0x30]", // information[CODE]
    "mov rdx, [r8 + 0x28]", // information[FRAME]
    "call rcx",
    "mov r8, rax",
    "mov rcx, [rsp + 0x20]",
    "lea rdx, [rsp + 0x30]",
    "call {leave}",
    "nop",
    "add rsp, 0x58",
    "ret",
    ".seh_endproc",
    ".globl cxx_guarded",
    ".seh_proc cxx_guarded",
    "cxx_guarded:",
    "sub rsp, 0x28",
    ".seh_stackalloc 0x28",
    ".seh_handler {thrown}, @except",
    ".seh_endprologue",
    "mov rax, rcx",
    "mov rcx, rdx",
    "mov rdx, r8",
    "mov r8, r9",
    "call rax",
    "nop",
    "add rsp, 0x28",
    "ret",
    ".seh_endproc",
    enter = sym enter,
    leave = sym leave,
    left = sym cxx_catch_left,
    thrown = sym cxx_guard_reached,
);

unsafe extern "C" {
    fn cxx_catch();
}

unsafe extern "system" {
    #[link_name = "cxx_guarded"]
    pub fn guarded(function: u64, a: u64, b: u64, c: u64);
}

/// Where `cxx_catch` keeps its `Active`, from its frame.
const AT_ACTIVE: u64 = 0x30;

unsafe extern "system" fn enter(unwind: *mut Record, active: *mut Active) {
    let block = Block(unsafe { (*unwind).information });
    let (state, record) = (state(), block.exception());
    unsafe {
        active.write(Active {
            record,
            around: (*state).catches,
            outer_record: (*state).record,
            outer_context: (*state).context,
        });
        (*state).catches = active;
        ((*state).record, (*state).context) = (record, block.0[CONTEXT] as *mut u8);
        if is_cxx(&*record) {
            (*state).uncaught = (*state).uncaught.saturating_sub(1);
        }
    }
}

/// The block returned `value`: 0 or 1 choose from the addresses in the tables, if there are any.
unsafe extern "system" fn leave(unwind: *mut Record, active: *mut Active, value: u64) -> u64 {
    finish(active, null_mut());
    let block = Block(unsafe { (*unwind).information });
    match block.0[NEXT..NEXT + 2].get(value as usize) {
        Some(&next) if next != 0 => next,
        _ => value,
    }
}

/// Takes the block out of the list and ends its exception object, unless `leaving` (the exception that leaves the
/// block, or null) or a block around still has the same one.
fn finish(active: *mut Active, leaving: *mut Record) {
    let state = state();
    let ended = unsafe { active.read() };
    unsafe {
        (*state).catches = ended.around;
        ((*state).record, (*state).context) = (ended.outer_record, ended.outer_context);
    }
    let Some(thrown) = Thrown::of(unsafe { &*ended.record }) else { return };
    let same = |record: *mut Record| {
        unsafe { record.as_ref() }.and_then(Thrown::of).is_some_and(|other| other.object == thrown.object)
    };
    let mut around = ended.around;
    while let Some(block) = unsafe { around.as_ref() } {
        if same(block.record) {
            return;
        }
        around = block.around;
    }
    if !same(leaving) {
        thrown.destroy();
    }
}

/// The handler of `cxx_catch`: an exception (`record`, or the one its unwind carries) leaves the block.
unsafe extern "system" fn cxx_catch_left(
    record: *mut Record,
    frame: u64,
    _context: *mut Context,
    _dispatch: *mut Dispatcher,
) -> i32 {
    let active = (frame + AT_ACTIVE) as *mut Active;
    // the block may be over already: its exception object was being destroyed
    if unsafe { (*state()).catches } == active {
        finish(active, Block::running(record).map_or(record, |block| block.exception()));
    }
    CONTINUE_SEARCH
}

/// The handler of `cxx_guarded`: C++ says that the program ends.
unsafe extern "system" fn cxx_guard_reached(
    record: *mut Record,
    _frame: u64,
    _context: *mut Context,
    _dispatch: *mut Dispatcher,
) -> i32 {
    let record = unsafe { &*record };
    if record.flags & (EXCEPTION_UNWINDING | EXCEPTION_EXIT_UNWIND) == 0 && is_cxx(record) {
        runtime::terminate();
    }
    CONTINUE_SEARCH
}
