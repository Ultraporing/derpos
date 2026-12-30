//! Structured exception handling for programs: `RaiseException`, the x64 stack unwinding functions and
//! `__C_specific_handler`. They run in the program, as they do in ntdll on Windows: a handler is user code, called
//! with a stack the unwinder keeps intact. The kernel only says which module an address lies in.

mod context;
mod cxx;
mod dispatch;
mod epilog;
mod fault;
mod float;
mod image;
mod resume;
mod scope;
mod thread;
mod unwind;
mod vectored;

use core::arch::{global_asm, naked_asm};
use core::ffi::c_void;
use core::sync::atomic::{AtomicUsize, Ordering};

use crate::once::put;
use context::Context;
use dispatch::{Dispatcher, Record, dispatch_exception, special_frame, terminate, unwind};
use image::{Image, module_of};
use resume::RtlRestoreContext;

const MAXIMUM_PARAMETERS: usize = 15;

/// The filter that SetUnhandledExceptionFilter put in (an address), or 0.
static FILTER: AtomicUsize = AtomicUsize::new(0);

#[repr(C)]
pub struct Pointers {
    record: *mut Record,
    context: *mut Context,
}

type TopFilter = unsafe extern "system" fn(*const Pointers) -> i32;

/// An exception nobody handled: the filter of the program decides (-1 goes on where it happened), else it ends. A CPU
/// fault the program did not handle ends as it always did (the kernel says what happened, exit code 139).
fn unhandled(record: *mut Record, context: *mut Context, fault: bool) -> ! {
    let filter = FILTER.load(Ordering::Acquire);
    if filter != 0 {
        let pointers = Pointers { record, context };
        let run: TopFilter = unsafe { core::mem::transmute(filter) };
        match unsafe { run(&pointers) } {
            -1 => unsafe { RtlRestoreContext(context, record.cast()) },
            1 => terminate(unsafe { (*record).code }),
            _ => {}
        }
    }
    if fault {
        fault::stopped(record);
    }
    terminate(unsafe { (*record).code })
}

/// The body of RaiseException and RtlRaiseException: the exception happened in `context`, the caller's registers.
extern "system" fn raise_record(record: *mut Record, context: *mut Context) -> ! {
    unsafe { (*thread::state()).fault = core::ptr::null_mut() };
    if find_handler(record, context) {
        vectored::run_continue(record, context);
        unsafe { RtlRestoreContext(context, record.cast()) };
    }
    unhandled(record, context, false)
}

/// The first pass: the vectored handlers, then the frames' handlers. True: go on with `context`.
fn find_handler(record: *mut Record, context: *mut Context) -> bool {
    vectored::run_exception(record, context) || dispatch_exception(record, context)
}

extern "system" fn raise_exception(
    code: u32,
    flags: u32,
    count: u32,
    arguments: *const u64,
    context: *mut Context,
) -> ! {
    let mut record = Record::new(code, flags, unsafe { (*context).rip() });
    let wanted = (count as usize).min(MAXIMUM_PARAMETERS);
    record.count = wanted as u32;
    if !arguments.is_null() {
        for (i, slot) in record.information.iter_mut().take(wanted).enumerate() {
            *slot = unsafe { arguments.add(i).read_unaligned() };
        }
    }
    raise_record(&mut record, context)
}

extern "system" fn unwind_with(frame: u64, target: u64, record: *mut Record, value: u64, context: *mut Context) -> ! {
    unwind(frame, target, record, value, context)
}

// The entry points that need the registers of their caller: the context lives in their stack frame, which has unwind
// information, so that a walk through them (a handler that calls RtlUnwindEx) finds its way up.
macro_rules! shim {
    ($name:literal, $target:literal) => {
        concat!(
            ".seh_proc ",
            $name,
            "\n",
            $name,
            ":\n",
            "sub rsp, 0x508\n",
            ".seh_stackalloc 0x508\n",
            ".seh_endprologue\n",
            "lea rax, [rsp + 0x30]\n",
            crate::capture_context!("0x508", "0x510"),
            "mov [rsp + 0x20], rax\n",
            "call ",
            $target,
            "\n",
            "int3\n",
            ".seh_endproc\n",
        )
    };
}

global_asm!(
    ".text",
    shim!("seh_raise_shim", "{raise}"),
    shim!("seh_raise_record_shim", "{record}"),
    shim!("seh_unwind_shim", "{unwind}"),
    raise = sym raise_exception,
    record = sym raise_record_args,
    unwind = sym unwind_with,
);

/// RtlRaiseException(record): its own first argument and the context in the second.
extern "system" fn raise_record_args(
    record: *mut Record,
    _unused: u64,
    _unused2: u64,
    _unused3: u64,
    context: *mut Context,
) -> ! {
    unsafe { (*record).address = (*context).rip() };
    raise_record(record, context)
}

unsafe extern "C" {
    fn seh_raise_shim();
    fn seh_raise_record_shim();
    fn seh_unwind_shim();
}

#[unsafe(no_mangle)]
#[unsafe(naked)]
pub unsafe extern "system" fn RaiseException(_code: u32, _flags: u32, _count: u32, _arguments: *const u64) {
    naked_asm!("jmp {shim}", shim = sym seh_raise_shim)
}

#[unsafe(no_mangle)]
#[unsafe(naked)]
pub unsafe extern "system" fn RtlRaiseException(_record: *mut Record) {
    naked_asm!("jmp {shim}", shim = sym seh_raise_record_shim)
}

#[unsafe(no_mangle)]
#[unsafe(naked)]
pub unsafe extern "system" fn RtlUnwindEx(
    _frame: u64,
    _target: u64,
    _record: *mut Record,
    _value: u64,
    _context: *mut Context,
    _history: *mut c_void,
) {
    naked_asm!("jmp {shim}", shim = sym seh_unwind_shim)
}

#[unsafe(no_mangle)]
#[unsafe(naked)]
pub unsafe extern "system" fn RtlUnwind(_frame: u64, _target: u64, _record: *mut Record, _value: u64) {
    naked_asm!("jmp {shim}", shim = sym seh_unwind_shim)
}

/// RtlPcToFileHeader is the kernel's; the rest of the lookup is here.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn RtlLookupFunctionEntry(pc: u64, base: *mut u64, _history: *mut c_void) -> *const c_void {
    let Some(image) = module_of(pc).and_then(Image::at) else { return core::ptr::null() };
    if !base.is_null() {
        unsafe { base.write(image.base) };
    }
    image.function_at(pc).map_or(core::ptr::null(), |entry| entry.address as *const c_void)
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn RtlVirtualUnwind(
    kind: u32,
    base: u64,
    pc: u64,
    function: *const [u32; 3],
    context: *mut Context,
    data: *mut u64,
    frame: *mut u64,
    _pointers: *mut c_void,
) -> *const c_void {
    let context = unsafe { &mut *context };
    if let Some((next, _)) = special_frame(pc, context.rsp()) {
        let at = context.rsp();
        *context = next;
        unsafe { put(data, 0) };
        unsafe { put(frame, at) };
        return core::ptr::null();
    }
    let image = Image::at(base);
    let entry = image.as_ref().and_then(|i| i.function_in((function as u64).wrapping_sub(i.base)));
    let found = match (&image, entry) {
        (Some(image), Some(entry)) => unwind::virtual_unwind(kind, image, pc, entry, context),
        _ => None,
    };
    let found = found.unwrap_or_else(|| unwind::leaf(context));
    unsafe { put(data, found.data) };
    unsafe { put(frame, found.frame) };
    found.handler as *const c_void
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn __C_specific_handler(
    record: *mut Record,
    frame: u64,
    context: *mut Context,
    dispatch: *mut Dispatcher,
) -> i32 {
    unsafe { scope::c_specific_handler(record, frame, context, dispatch) }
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
