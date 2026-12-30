//! The frames of 32 bit structured exception handling: a list of registrations on the stack, its head at `fs:[0]`,
//! each with the address of the next one and of a handler. Finding the handler of an exception (the first pass) and
//! `RtlUnwind`, which calls the handlers of the frames that are left (the second), as ntdll does them on Windows.
//! The list is the program's: a frame must lie in the thread's stack, be aligned and above the one before it, so that
//! a damaged list ends the walk.

use core::arch::{asm, naked_asm};
use core::ptr::null_mut;

pub const EXCEPTION_NONCONTINUABLE: u32 = 1;
pub const EXCEPTION_UNWINDING: u32 = 2;
pub const EXCEPTION_EXIT_UNWIND: u32 = 4;
const EXCEPTION_STACK_INVALID: u32 = 8;
const EXCEPTION_NESTED_CALL: u32 = 0x10;
const STATUS_UNWIND: u32 = 0xC000_0027;
pub const STATUS_NONCONTINUABLE_EXCEPTION: u32 = 0xC000_0025;
const STATUS_INVALID_DISPOSITION: u32 = 0xC000_0026;
const STATUS_BAD_STACK: u32 = 0xC000_0028;
const STATUS_INVALID_UNWIND_TARGET: u32 = 0xC000_0029;

const CONTINUE_EXECUTION: i32 = 0;
const CONTINUE_SEARCH: i32 = 1;
const NESTED: i32 = 2;
const COLLIDED: i32 = 3;

/// The end of the list.
const END: u32 = u32::MAX;

/// EXCEPTION_RECORD
#[repr(C)]
pub struct Record {
    pub code: u32,
    pub flags: u32,
    pub nested: *mut Record,
    pub address: u32,
    pub count: u32,
    pub information: [u32; 15],
}

impl Record {
    pub const fn new(code: u32, flags: u32, address: u32) -> Record {
        Record { code, flags, nested: null_mut(), address, count: 0, information: [0; 15] }
    }
}

/// EXCEPTION_ROUTINE; the last argument takes the frame a nested or collided answer names.
type Routine = unsafe extern "C" fn(*mut Record, u32, *mut u8, *mut u32) -> i32;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    /// DerpOS' own: ends the program at once, without the DLL detach calls; `say` prints that nobody handled it.
    fn DerpUnhandled(code: u32, say: u32) -> !;
}

/// Ends the program: the exception was not handled, or the stack was damaged. `say`: the console is told.
pub fn terminate(code: u32, say: bool) -> ! {
    unsafe { DerpUnhandled(code, say.into()) }
}

/// What exception handling keeps for each thread, in the fields of the thread environment block that Windows leaves to
/// user mode code (User32Reserved), so that it needs no allocation and no lock.
#[repr(C)]
pub struct State {
    /// A walk reads the program's list: a fault now is the walk's own.
    pub walking: u32,
    /// The record of the CPU fault that is dispatched.
    pub fault: *mut Record,
}

const STATE_AT: u32 = 0x44;

/// The word of the thread environment block at `offset`.
fn teb(offset: u32) -> u32 {
    let value: u32;
    unsafe { asm!("mov {0}, fs:[{1}]", out(reg) value, in(reg) offset, options(nostack, readonly, preserves_flags)) };
    value
}

fn set_head(frame: u32) {
    unsafe { asm!("mov dword ptr fs:[0], {0}", in(reg) frame, options(nostack, preserves_flags)) };
}

pub fn state() -> *mut State {
    (teb(0x18) + STATE_AT) as *mut State
}

/// Is `frame` a place for a registration in this thread's stack?
fn in_stack(frame: u32) -> bool {
    let (base, limit) = (teb(4), teb(8));
    frame % 4 == 0 && frame >= limit && frame < base && base - frame >= 8
}

/// The next frame and the handler of the one at `frame`; None if the list is damaged there.
fn read(frame: u32) -> Option<(u32, u32)> {
    if !in_stack(frame) {
        return None;
    }
    let state = state();
    unsafe { (&raw mut (*state).walking).write_volatile(1) };
    let words = unsafe { (frame as *const [u32; 2]).read_volatile() };
    unsafe { (&raw mut (*state).walking).write_volatile(0) };
    let [next, handler] = words;
    // the stack grows towards lower addresses: a list that does not go up is a loop; no handler lies on the stack
    let fine = (next == END || next > frame) && handler != 0 && !(teb(8)..teb(4)).contains(&handler);
    fine.then_some((next, handler))
}

/// Calls `handler` below a registration of our own, whose handler `guard` answers for an exception or an unwind that
/// comes from the call and names the frame it is about.
#[unsafe(naked)]
unsafe extern "C" fn execute(
    _record: *mut Record,
    _frame: u32,
    _context: *mut u8,
    _dispatch: *mut u32,
    _handler: u32,
    _guard: Routine,
) -> i32 {
    naked_asm!(
        "push ebp",
        "mov ebp, esp",
        "push ebx",
        "push esi",
        "push edi",
        "push dword ptr [ebp + 12]", // the frame the handler is of
        "push dword ptr [ebp + 28]", // the guard
        "push dword ptr fs:[0]",
        "mov fs:[0], esp",
        "push dword ptr [ebp + 20]",
        "push dword ptr [ebp + 16]",
        "push dword ptr [ebp + 12]",
        "push dword ptr [ebp + 8]",
        "call dword ptr [ebp + 24]",
        "lea esp, [ebp - 24]",
        // a handler that unwound past our frame has taken it out of the list already
        "cmp dword ptr fs:[0], esp",
        "jne 2f",
        "mov ecx, [esp]",
        "mov fs:[0], ecx",
        "2:",
        "add esp, 12",
        "pop edi",
        "pop esi",
        "pop ebx",
        "pop ebp",
        "ret",
    )
}

/// The frame our registration `guard` is about.
unsafe fn guarded(guard: u32) -> u32 {
    unsafe { *(guard as *const u32).add(2) }
}

/// An exception inside a handler that was asked about an exception: it is nested up to that handler's frame.
unsafe extern "C" fn nested_guard(record: *mut Record, frame: u32, _context: *mut u8, dispatch: *mut u32) -> i32 {
    if unsafe { (*record).flags } & (EXCEPTION_UNWINDING | EXCEPTION_EXIT_UNWIND) != 0 {
        return CONTINUE_SEARCH;
    }
    unsafe { *dispatch = guarded(frame) };
    NESTED
}

/// An unwind through a handler that was called to unwind: it goes on behind that handler's frame.
unsafe extern "C" fn unwind_guard(record: *mut Record, frame: u32, _context: *mut u8, dispatch: *mut u32) -> i32 {
    if unsafe { (*record).flags } & (EXCEPTION_UNWINDING | EXCEPTION_EXIT_UNWIND) == 0 {
        return CONTINUE_SEARCH;
    }
    unsafe { *dispatch = guarded(frame) };
    COLLIDED
}

/// A handler gave an answer that cannot be followed: that is an exception of its own.
fn raise_from(record: *mut Record, code: u32) -> ! {
    let mut nested = Record::new(code, EXCEPTION_NONCONTINUABLE, 0);
    nested.nested = record;
    unsafe { super::RtlRaiseException(&mut nested) };
    terminate(code, true)
}

/// The first pass: asks the handlers of the frames, the newest first. True: one said to go on with `context` (which it
/// may have changed); false: nobody handled the exception.
pub fn dispatch_exception(record: *mut Record, context: *mut u8) -> bool {
    let mut frame = teb(0);
    let mut nested = 0;
    while frame != END {
        let Some((_, handler)) = read(frame) else {
            unsafe { (*record).flags |= EXCEPTION_STACK_INVALID };
            return false;
        };
        let mut named = 0;
        let answer = unsafe { execute(record, frame, context, &mut named, handler, nested_guard) };
        if nested == frame {
            unsafe { (*record).flags &= !EXCEPTION_NESTED_CALL };
            nested = 0;
        }
        match answer {
            CONTINUE_EXECUTION if unsafe { (*record).flags } & EXCEPTION_NONCONTINUABLE == 0 => return true,
            CONTINUE_EXECUTION => raise_from(record, STATUS_NONCONTINUABLE_EXCEPTION),
            CONTINUE_SEARCH => {}
            NESTED => {
                unsafe { (*record).flags |= EXCEPTION_NESTED_CALL };
                nested = nested.max(named);
            }
            _ => raise_from(record, STATUS_INVALID_DISPOSITION),
        }
        // read again: the handler may have changed the list
        let Some((next, _)) = read(frame) else {
            unsafe { (*record).flags |= EXCEPTION_STACK_INVALID };
            return false;
        };
        frame = next;
    }
    false
}

/// `RtlUnwind(target frame, target address, record, value)`: calls the handlers of the frames below the target (0:
/// all of them) so that they run their termination handlers, and takes them out of the list. It returns to its caller,
/// as every 32 bit program expects: the target address is not used.
pub extern "system" fn unwind(target: u32, record: *mut Record, context: *mut u8) {
    let mut local = Record::new(STATUS_UNWIND, 0, 0);
    let record = if record.is_null() { &raw mut local } else { record };
    let extra = if target == 0 { EXCEPTION_EXIT_UNWIND } else { 0 };
    // the handler of a fault may go on elsewhere: its record is over, unless the target lies below it (an unwind inside
    // a filter or handler of that fault)
    let state = state();
    if target == 0 || target > unsafe { (*state).fault } as u32 {
        unsafe { (*state).fault = null_mut() };
    }
    unsafe { (*record).flags |= EXCEPTION_UNWINDING | extra };
    let mut frame = teb(0);
    while frame != target && !(target == 0 && frame == END) {
        if target != 0 && frame > target {
            // also the end of the list: the target is no frame of it
            terminate(STATUS_INVALID_UNWIND_TARGET, true);
        }
        let Some((_, handler)) = read(frame) else { terminate(STATUS_BAD_STACK, true) };
        let mut named = 0;
        match unsafe { execute(record, frame, context, &mut named, handler, unwind_guard) } {
            CONTINUE_SEARCH => {}
            // go on with the frame the other unwind had reached
            COLLIDED if named > frame => frame = named,
            _ => terminate(STATUS_INVALID_DISPOSITION, true),
        }
        let Some((next, _)) = read(frame) else { terminate(STATUS_BAD_STACK, true) };
        set_head(next);
        frame = next;
    }
}
