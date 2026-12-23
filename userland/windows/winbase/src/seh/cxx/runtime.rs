//! The functions around C++ exceptions that programs import from the runtime (vcruntime140, ucrtbase).

use core::ffi::c_void;
use core::ptr::null_mut;
use core::sync::atomic::{AtomicUsize, Ordering};

use super::super::RaiseException;
use super::super::dispatch::EXCEPTION_NONCONTINUABLE;
use super::super::image::module_of;
use super::super::thread::state;
use super::{CXX_EXCEPTION, MAGIC};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetProcessHeap() -> *mut c_void;
    fn HeapAlloc(heap: *mut c_void, flags: u32, size: usize) -> *mut c_void;
    fn HeapFree(heap: *mut c_void, flags: u32, block: *mut c_void) -> i32;
}

/// How `abort` ends a program on Windows (STATUS_STACK_BUFFER_OVERRUN, the code of a fast fail).
const ABORTED: u32 = 0xC000_0409;

/// The function `set_terminate` put in, or 0.
static TERMINATE: AtomicUsize = AtomicUsize::new(0);

#[unsafe(no_mangle)]
pub extern "system" fn set_terminate(handler: usize) -> usize {
    TERMINATE.swap(handler, Ordering::AcqRel)
}

#[unsafe(no_mangle)]
pub extern "system" fn terminate() -> ! {
    let handler = TERMINATE.load(Ordering::Acquire);
    if handler != 0 {
        let run: extern "system" fn() = unsafe { core::mem::transmute(handler) };
        run();
    }
    super::super::dispatch::terminate(ABORTED)
}

#[unsafe(no_mangle)]
pub extern "system" fn __std_terminate() -> ! {
    terminate()
}

/// `throw object;`, and `throw;` (no object): that raises the exception again whose `catch` block runs.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn _CxxThrowException(object: u64, info: u64) -> ! {
    let state = state();
    unsafe {
        (*state).uncaught += 1;
        if object != 0 || info != 0 {
            let module = module_of(info).unwrap_or(0);
            let arguments = [*MAGIC.start(), object, info, module];
            RaiseException(CXX_EXCEPTION, EXCEPTION_NONCONTINUABLE, 4, arguments.as_ptr());
        } else if let Some(record) = (*state).record.as_ref() {
            RaiseException(record.code, EXCEPTION_NONCONTINUABLE, record.count, record.information.as_ptr());
        }
    }
    terminate()
}

/// Where the thread keeps the exception of the `catch` block that runs.
#[unsafe(no_mangle)]
pub extern "system" fn __current_exception() -> *mut c_void {
    unsafe { (&raw mut (*state()).record).cast() }
}

#[unsafe(no_mangle)]
pub extern "system" fn __current_exception_context() -> *mut c_void {
    unsafe { (&raw mut (*state()).context).cast() }
}

#[unsafe(no_mangle)]
pub extern "system" fn __uncaught_exceptions() -> i32 {
    unsafe { (*state()).uncaught as i32 }
}

#[unsafe(no_mangle)]
pub extern "system" fn __uncaught_exception() -> u8 {
    (__uncaught_exceptions() != 0) as u8
}

/// The text of a `std::exception`, and whether it is a copy on the heap.
#[repr(C)]
pub struct ExceptionData {
    text: *mut u8,
    owned: u8,
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn __std_exception_copy(from: *const ExceptionData, to: *mut ExceptionData) {
    unsafe {
        let (text, owned) = ((*from).text, (*from).owned != 0);
        if !owned || text.is_null() {
            return to.write(ExceptionData { text, owned: 0 });
        }
        let size = crate::cmem::strlen(text.cast()) + 1;
        let copy: *mut u8 = HeapAlloc(GetProcessHeap(), 0, size).cast();
        if !copy.is_null() {
            core::ptr::copy_nonoverlapping(text, copy, size);
            to.write(ExceptionData { text: copy, owned: 1 });
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn __std_exception_destroy(data: *mut ExceptionData) {
    unsafe {
        if (*data).owned != 0 {
            HeapFree(GetProcessHeap(), 0, (*data).text.cast());
        }
        data.write(ExceptionData { text: null_mut(), owned: 0 });
    }
}
