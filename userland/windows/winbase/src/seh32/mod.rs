//! Structured exception handling for 32 bit programs: `RaiseException`, `RtlUnwind`, CPU faults and the unhandled
//! exception filter, in the program as ntdll has them. The handlers are those the program's code (or its C runtime:
//! `__try`, C++ exceptions) registers at `fs:[0]`.

mod context;
mod dispatch;
#[path = "../seh/float.rs"]
mod float;
#[path = "../seh/vectored.rs"]
mod vectored;

use core::arch::naked_asm;
use core::sync::atomic::{AtomicUsize, Ordering};

use context::{Context, capture, resume};
use dispatch::{Record, STATUS_NONCONTINUABLE_EXCEPTION, dispatch_exception, state, terminate};

const MAXIMUM_PARAMETERS: u32 = 15;
/// The vectors of the CPU for exceptions of the x87 and the SSE unit.
const X87_FAULT: u32 = 16;
const SSE_FAULT: u32 = 19;

/// The filter that SetUnhandledExceptionFilter put in (an address), or 0.
static FILTER: AtomicUsize = AtomicUsize::new(0);

#[repr(C)]
pub struct Pointers {
    record: *mut Record,
    context: *mut Context,
}

type TopFilter = unsafe extern "system" fn(*const Pointers) -> i32;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    /// DerpOS' own: prints what the kernel noted about the fault (after the record) and ends the program with 139.
    fn DerpFaultStopped(details: *const u32) -> !;
}

/// The kernel puts the fault's details behind the record: vector, error code, eip and the address that was accessed.
fn stopped(record: *mut Record) -> ! {
    unsafe { DerpFaultStopped(record.add(1).cast()) }
}

/// The first pass: the vectored handlers, then the frames' handlers. True: go on with `context`.
fn find_handler(record: *mut Record, context: *mut Context) -> bool {
    vectored::run_exception(record, context) || dispatch_exception(record, context.cast())
}

/// Goes on in `context`; a fault that was dispatched is over.
fn go_on(context: *mut Context) -> ! {
    unsafe {
        (*state()).fault = core::ptr::null_mut();
        resume(context)
    }
}

/// Dispatches the exception; goes on in `context` if a handler says so. Else the filter of the program decides (-1
/// goes on), else it ends; a CPU fault the program did not handle ends as it always did.
fn run(record: *mut Record, context: *mut Context, fault: bool) -> ! {
    if find_handler(record, context) {
        vectored::run_continue(record, context);
        go_on(context);
    }
    let filter = FILTER.load(Ordering::Acquire);
    if filter != 0 {
        let pointers = Pointers { record, context };
        let filter: TopFilter = unsafe { core::mem::transmute(filter) };
        match unsafe { filter(&pointers) } {
            -1 if unsafe { (*record).flags } & dispatch::EXCEPTION_NONCONTINUABLE == 0 => go_on(context),
            -1 => terminate(STATUS_NONCONTINUABLE_EXCEPTION, true),
            1 => terminate(unsafe { (*record).code }, false),
            _ => {}
        }
    }
    if fault {
        stopped(record);
    }
    terminate(unsafe { (*record).code }, true)
}

unsafe extern "C" fn raise(code: u32, flags: u32, count: u32, arguments: *const u32, context: *mut Context) -> ! {
    let mut record = Record::new(code, flags & dispatch::EXCEPTION_NONCONTINUABLE, unsafe { (*context).eip() });
    if !arguments.is_null() {
        record.count = count.min(MAXIMUM_PARAMETERS);
        for i in 0..record.count as usize {
            record.information[i] = unsafe { arguments.add(i).read_unaligned() };
        }
    }
    run(&mut record, context, false)
}

unsafe extern "C" fn raise_record(record: *mut Record, context: *mut Context) -> ! {
    unsafe { (*record).address = (*context).eip() };
    run(record, context, false)
}

/// `RtlUnwind` returns to its caller, so the context is only what the handlers get to see.
unsafe extern "C" fn unwind_with(target: u32, _ip: u32, record: *mut Record, value: u32, context: *mut Context) -> ! {
    dispatch::unwind(target, record, context.cast());
    unsafe {
        (*context).0[0xB0 / 4] = value;
        resume(context)
    }
}

#[unsafe(no_mangle)]
#[unsafe(naked)]
pub unsafe extern "system" fn RaiseException(_code: u32, _flags: u32, _count: u32, _arguments: *const u32) {
    capture!(16, raise, "0x2E0", "0x2DC", "0x2D8", "0x2D4")
}

#[unsafe(no_mangle)]
#[unsafe(naked)]
pub unsafe extern "system" fn RtlRaiseException(_record: *mut Record) {
    capture!(4, raise_record, "0x2D4")
}

#[unsafe(no_mangle)]
#[unsafe(naked)]
pub unsafe extern "system" fn RtlUnwind(_frame: u32, _ip: u32, _record: *mut Record, _value: u32) {
    capture!(16, unwind_with, "0x2E0", "0x2DC", "0x2D8", "0x2D4")
}

/// Which of the units' exceptions it was only shows in their status, which the kernel leaves to this side.
fn name_floating_point(record: &mut Record, context: &Context) {
    let vector = unsafe { (&raw mut *record).add(1).cast::<u32>().read() };
    // the `fxsave` area: control and status words, then MXCSR at 24
    let (words, mxcsr) = (context.0[0xCC / 4], context.0[0xCC / 4 + 6]);
    let (control, status) = (words & 0xFFFF, words >> 16);
    match vector {
        X87_FAULT => {
            record.code = float::floating_point_code(status & !control & 0x3F);
            (record.count, record.information[0]) = (1, 0);
        }
        SSE_FAULT => {
            record.code = float::floating_point_code(mxcsr & !(mxcsr >> 7) & 0x3F);
            (record.count, record.information[0], record.information[1]) = (2, 0, mxcsr);
        }
        _ => {}
    }
}

unsafe extern "C" fn dispatch_fault(record: *mut Record, context: *mut Context) -> ! {
    let state = state();
    unsafe {
        // the walk itself hit memory that is not there: the stack is damaged, no handler can be found
        if (*state).walking != 0 {
            stopped(if (*state).fault.is_null() { record } else { (*state).fault });
        }
        (*state).fault = record;
        name_floating_point(&mut *record, &*context);
    }
    run(record, context, true)
}

/// Where the kernel continues a thread that faulted, with pointers to the record and the context on its stack. The
/// floating point state is still the program's and goes into the context first (the kernel places it so that the area
/// is aligned); `fnclex` forgets an x87 exception that would come again in the handler.
#[unsafe(no_mangle)]
#[unsafe(naked)]
pub unsafe extern "C" fn KiUserExceptionDispatcher(_record: *mut Record, _context: *mut Context) {
    naked_asm!(
        "cld",
        "mov eax, [esp + 8]",
        "fxsave [eax + 0xCC]",
        "fnsave [eax + 0x1C]", // FloatSave has them in FSAVE's form; it empties the unit, which gets them back
        "fxrstor [eax + 0xCC]",
        "fnclex",
        "or dword ptr [eax], 0x28", // the floating point and the extended registers are there
        "jmp {next}",
        next = sym dispatch_fault,
    )
}

#[unsafe(no_mangle)]
pub extern "system" fn SetUnhandledExceptionFilter(filter: usize) -> usize {
    FILTER.swap(filter, Ordering::AcqRel)
}

/// UnhandledExceptionFilter(pointers): the program's own filter if there is one, else search on.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn UnhandledExceptionFilter(pointers: *const Pointers) -> i32 {
    let filter = FILTER.load(Ordering::Acquire);
    if filter == 0 {
        return 0;
    }
    let run: TopFilter = unsafe { core::mem::transmute(filter) };
    unsafe { run(pointers) }
}
