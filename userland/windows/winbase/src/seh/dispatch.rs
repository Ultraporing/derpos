//! Finding the handler of an exception (the first pass) and running the termination handlers on the way to it (the
//! second pass, `unwind`). This is what ntdll's RtlDispatchException and RtlUnwindEx do on Windows; the frames are
//! walked with the unwind tables of the program and its DLLs.

use super::context::Context;
use super::image::{Image, module_of};
use super::unwind::{Frame, UNW_FLAG_EHANDLER, UNW_FLAG_UHANDLER, leaf, virtual_unwind};

pub const EXCEPTION_NONCONTINUABLE: u32 = 1;
pub const EXCEPTION_UNWINDING: u32 = 2;
pub const EXCEPTION_EXIT_UNWIND: u32 = 4;
pub const EXCEPTION_TARGET_UNWIND: u32 = 0x20;
const STATUS_UNWIND: u32 = 0xC000_0027;
const STATUS_INVALID_DISPOSITION: u32 = 0xC000_0026;
const STATUS_BAD_STACK: u32 = 0xC000_0028;

/// More frames than any stack of a program has: a walk that goes on this long is a loop in damaged tables.
const FRAME_LIMIT: u32 = 8192;

/// EXCEPTION_RECORD
#[repr(C)]
pub struct Record {
    pub code: u32,
    pub flags: u32,
    pub nested: *mut Record,
    pub address: u64,
    pub count: u32,
    pub information: [u64; 15],
}

impl Record {
    pub const fn new(code: u32, flags: u32, address: u64) -> Record {
        Record { code, flags, nested: core::ptr::null_mut(), address, count: 0, information: [0; 15] }
    }
}

/// DISPATCHER_CONTEXT
#[repr(C)]
pub struct Dispatcher {
    pub control_pc: u64,
    pub image_base: u64,
    pub function: u64,
    pub frame: u64,
    pub target_ip: u64,
    pub context: *mut Context,
    pub handler: u64,
    pub handler_data: u64,
    pub history: u64,
    pub scope: u32,
    pub fill: u32,
}

/// EXCEPTION_ROUTINE: a language handler.
pub type Routine = unsafe extern "system" fn(*mut Record, u64, *mut Context, *mut Dispatcher) -> i32;

const CONTINUE_EXECUTION: i32 = 0;
const CONTINUE_SEARCH: i32 = 1;
const NESTED: i32 = 2;
const COLLIDED: i32 = 3;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn ExitProcess(code: u32) -> !;
}

/// Ends the program: the exception was not handled, or the stack was damaged.
pub fn terminate(code: u32) -> ! {
    unsafe { ExitProcess(code) }
}

/// One frame of the walk: the registers as they are at the call that leaves the frame, the frame's image and the
/// unwind result. `next` holds the caller's registers.
struct Step {
    base: u64,
    function: u64,
    frame: Frame,
    next: Context,
    /// `next` is the context of a CPU fault: it may be an address in no module (a call through a null pointer), which
    /// is unwound like a leaf function.
    faulted: bool,
}

/// Unwinds the frame `context` is in; None where the walk ends: an address in no module (except for a fault's own
/// context, `faulted`), or damaged tables.
fn step(kind: u32, context: &Context, faulted: bool) -> Option<Step> {
    let pc = context.rip();
    if let Some(next) = super::fault::faulting_context(pc, context.rsp()) {
        let frame = Frame { handler: 0, data: 0, frame: context.rsp() };
        return (next.rsp() > context.rsp()).then_some(Step { base: 0, function: 0, frame, next, faulted: true });
    }
    let Some(image) = module_of(pc).and_then(Image::at) else {
        let mut next = *context;
        let frame = leaf(&mut next);
        return (faulted && next.rsp() > context.rsp()).then_some(Step {
            base: 0,
            function: 0,
            frame,
            next,
            faulted: false,
        });
    };
    let mut next = *context;
    let (function, frame) = match image.function_at(pc) {
        Some(entry) => (entry.address, virtual_unwind(kind, &image, pc, entry, &mut next)?),
        None => (0, leaf(&mut next)),
    };
    // the stack grows towards lower addresses: a frame that does not move the stack pointer up is a loop
    (next.rsp() > context.rsp()).then_some(Step { base: image.base, function, frame, next, faulted: false })
}

/// Calls the language handler of a frame.
fn call(
    step: &Step,
    kind: u32,
    record: *mut Record,
    original: *mut Context,
    current: *mut Context,
    target: u64,
) -> i32 {
    let mut dispatch = Dispatcher {
        control_pc: unsafe { (*current).rip() },
        image_base: step.base,
        function: step.function,
        frame: step.frame.frame,
        target_ip: target,
        context: current,
        handler: step.frame.handler,
        handler_data: step.frame.data,
        history: 0,
        scope: 0,
        fill: 0,
    };
    let _ = kind;
    let routine: Routine = unsafe { core::mem::transmute(step.frame.handler) };
    unsafe { routine(record, step.frame.frame, original, &mut dispatch) }
}

/// The first pass: asks the handlers of the frames from `original` up. True: a handler said to go on with
/// `original` (which it may have changed); false: nobody handled the exception.
pub fn dispatch_exception(record: *mut Record, original: *mut Context) -> bool {
    let mut context = unsafe { *original };
    // a raised exception starts in a module; a CPU fault may start anywhere
    let mut faulted = true;
    for _ in 0..FRAME_LIMIT {
        let Some(found) = step(UNW_FLAG_EHANDLER, &context, faulted) else { return false };
        faulted = found.faulted;
        if found.frame.handler != 0 {
            match call(&found, UNW_FLAG_EHANDLER, record, original, &mut context, 0) {
                CONTINUE_EXECUTION => return unsafe { (*record).flags } & EXCEPTION_NONCONTINUABLE == 0,
                CONTINUE_SEARCH | NESTED | COLLIDED => {}
                _ => return false,
            }
        }
        context = found.next;
    }
    false
}

/// The second pass: unwinds from `context` to the frame `target_frame` (0: all frames), calling each handler for
/// the unwind, then continues at `target_ip` there with `value` in rax. Does not return.
pub fn unwind(target_frame: u64, target_ip: u64, record: *mut Record, value: u64, context: *mut Context) -> ! {
    // without a target address (the old RtlUnwind pattern) the call returns to its caller after the handlers ran
    // SAFETY: `context` is the caller's context record; a bitwise copy of plain data
    let original = unsafe { core::ptr::read(context) };
    let mut local = Record::new(STATUS_UNWIND, 0, unsafe { (*context).rip() });
    let record = if record.is_null() { &mut local as *mut Record } else { record };
    let extra = if target_frame == 0 { EXCEPTION_EXIT_UNWIND } else { 0 };
    unsafe { (*record).flags |= EXCEPTION_UNWINDING | extra };
    let mut faulted = true; // the first context may be a fault's
    for _ in 0..FRAME_LIMIT {
        let found = step(UNW_FLAG_UHANDLER, unsafe { &*context }, faulted);
        let Some(found) = found else {
            if target_frame == 0 {
                break;
            }
            terminate(STATUS_BAD_STACK);
        };
        let at_target = target_frame != 0 && found.frame.frame == target_frame;
        if at_target {
            unsafe { (*record).flags |= EXCEPTION_TARGET_UNWIND };
        }
        if found.frame.handler != 0 {
            match call(&found, UNW_FLAG_UHANDLER, record, context, context, target_ip) {
                CONTINUE_SEARCH | COLLIDED => {}
                _ => terminate(STATUS_INVALID_DISPOSITION),
            }
        }
        if at_target {
            break;
        }
        if target_frame != 0 && found.frame.frame > target_frame {
            terminate(STATUS_BAD_STACK);
        }
        faulted = found.faulted;
        unsafe { *context = found.next };
    }
    unsafe {
        if target_ip == 0 {
            core::ptr::write(context, original);
        }
        (*context).set_register(0, value);
        if target_ip != 0 {
            (*context).set_rip(target_ip);
        }
        super::context::RtlRestoreContext(context, record.cast());
    }
    // RtlRestoreContext does not return
    loop {}
}
