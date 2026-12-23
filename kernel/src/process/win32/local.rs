//! The functions whose 32 bit form differs from the 64 bit one (other structures, pointers written to memory), or
//! that a program with one thread and no DLL files of its own needs only an answer from.

use super::*;

/// ERROR_MOD_NOT_FOUND and ERROR_PROC_NOT_FOUND
const NO_MODULE: u32 = 126;
const NO_FUNCTION: u32 = 127;
/// sizeof(STARTUPINFOW) of a 32 bit program
const STARTUP_INFO: usize = 68;

/// The answer to `name`, or None for a function of the 64 bit layer. `args` hold the kernel's addresses already.
pub(super) fn call(p: &mut Process, name: &str, args: &[u64; 8]) -> Option<Result<u64, i32>> {
    let image = p.win32.as_ref().map_or(0, |w| w.image as u64);
    Some(Ok(match name {
        "GetModuleHandleA" | "GetModuleHandleW" => {
            if args[0] == 0 {
                image
            } else {
                fail(p, NO_MODULE)
            }
        }
        // (flags, name, &module)
        "GetModuleHandleExW" => {
            let found = if args[1] == 0 { image } else { 0 };
            p.store_dword(args[2], found as u32);
            if found == 0 { fail(p, NO_MODULE) } else { 1 }
        }
        "LoadLibraryExW" => fail(p, NO_MODULE),
        "GetProcAddress" => fail(p, NO_FUNCTION),
        "FreeLibrary" => 1,
        "GetStartupInfoW" => {
            if p.accessible(args[0], STARTUP_INFO as u64, true) {
                // SAFETY: that many writable bytes of the program, checked
                unsafe { core::ptr::write_bytes(args[0] as *mut u8, 0, STARTUP_INFO) }
                p.store_dword(args[0], STARTUP_INFO as u32);
            }
            0
        }
        // one thread: nothing to lock
        "InitializeCriticalSectionEx" => 1,
        "EnterCriticalSection" | "LeaveCriticalSection" | "DeleteCriticalSection" => 0,
        "InitializeSListHead" => {
            p.store_qword(args[0], 0);
            0
        }
        // no handler is kept: an exception ends the program
        "SetUnhandledExceptionFilter" | "UnhandledExceptionFilter" | "IsDebuggerPresent" => 0,
        "GetCurrentProcess" => u32::MAX as u64,
        "TerminateProcess" => {
            if args[0] as u32 == u32::MAX {
                return Some(Err(args[1] as i32));
            }
            fail(p, super::calls::NOT_SUPPORTED)
        }
        "RaiseException" => {
            let text = alloc::format!("\nWindows exception 0x{:x}: not handled\n", args[0] as u32);
            console::print_for(p.output_terminal, &text);
            return Some(Err(args[0] as i32));
        }
        _ => return None,
    }))
}

fn fail(p: &mut Process, error: u32) -> u64 {
    p.set_error(error);
    0
}
