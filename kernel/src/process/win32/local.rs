//! The functions whose 32 bit form differs from the 64 bit one (other structures, pointers written to memory), or
//! that a program with one thread only needs an answer from.

use super::*;

/// sizeof(STARTUPINFOW) and sizeof(CRITICAL_SECTION) of a 32 bit program
const STARTUP_INFO: usize = 68;
const CRITICAL_SECTION: usize = 24;
/// The `TlsAlloc` slots in the thread environment block, and what there is of them.
const TLS_SLOTS: u64 = 0xE10;
const TLS_COUNT: u64 = 64;
const NO_SLOT: u64 = u32::MAX as u64;
/// ERROR_INVALID_PARAMETER and ERROR_NO_MORE_ITEMS
const INVALID: u32 = 87;
const NO_MORE: u32 = 259;

fn clear(p: &mut Process, address: u64, length: usize) -> bool {
    let writable = p.accessible(address, length as u64, true);
    if writable {
        // SAFETY: that many writable bytes of the program, checked
        unsafe { core::ptr::write_bytes(address as *mut u8, 0, length) }
    }
    writable
}

/// `TlsAlloc` and its companions, on the 32 bit environment block.
fn slots(p: &mut Process, name: &str, args: &[u64; 8]) -> Option<u64> {
    let taken = p.win32.as_ref()?.tls_taken;
    let index = args[0];
    let slot = BASE + TEB + TLS_SLOTS + index.min(TLS_COUNT - 1) * 4;
    let known = index < TLS_COUNT && taken & 1 << index.min(63) != 0;
    Some(match name {
        "TlsAlloc" => {
            let free = (!taken).trailing_zeros() as u64;
            if free >= TLS_COUNT {
                p.set_error(NO_MORE);
                return Some(NO_SLOT);
            }
            p.win32.as_mut()?.tls_taken |= 1 << free;
            p.store_dword(BASE + TEB + TLS_SLOTS + free * 4, 0);
            free
        }
        "TlsFree" | "TlsGetValue" | "TlsSetValue" if !known => {
            p.set_error(INVALID);
            0
        }
        "TlsFree" => {
            p.win32.as_mut()?.tls_taken &= !(1 << index);
            1
        }
        "TlsGetValue" => {
            p.set_error(0);
            p.peek32(slot) as u64
        }
        "TlsSetValue" => {
            p.store_dword(slot, args[1] as u32);
            1
        }
        _ => return None,
    })
}

/// The answer to `name`, or None for a function of the 64 bit layer. `args` hold the kernel's addresses already.
pub(super) fn call(p: &mut Process, name: &str, args: &[u64; 8]) -> Option<Result<u64, i32>> {
    if let Some(answer) = modules::call(p, name, args).or_else(|| slots(p, name, args)) {
        return Some(Ok(answer));
    }
    Some(Ok(match name {
        "GetStartupInfoW" => {
            if clear(p, args[0], STARTUP_INFO) {
                p.store_dword(args[0], STARTUP_INFO as u32);
            }
            0
        }
        // one thread: nothing to lock
        "InitializeCriticalSection" => {
            clear(p, args[0], CRITICAL_SECTION);
            0
        }
        "InitializeCriticalSectionEx" | "InitializeCriticalSectionAndSpinCount" => {
            clear(p, args[0], CRITICAL_SECTION);
            1
        }
        "TryEnterCriticalSection" => 1,
        "EnterCriticalSection" | "LeaveCriticalSection" | "DeleteCriticalSection" => 0,
        "InitializeSListHead" => {
            p.store_qword(args[0], 0);
            0
        }
        // the first entry, the list is empty afterwards
        "InterlockedFlushSList" => {
            let first = p.peek32(args[0]);
            p.store_qword(args[0], 0);
            first as u64
        }
        // no handler is kept: an exception ends the program
        "SetUnhandledExceptionFilter" | "UnhandledExceptionFilter" | "IsDebuggerPresent" => 0,
        "GetCurrentProcess" => u32::MAX as u64,
        "TerminateProcess" => {
            if args[0] as u32 == u32::MAX {
                return Some(Err(args[1] as i32));
            }
            p.set_error(super::calls::NOT_SUPPORTED);
            0
        }
        "RaiseException" => {
            let text = alloc::format!("\nWindows exception 0x{:x}: not handled\n", args[0] as u32);
            console::print_for(p.output_terminal, &text);
            return Some(Err(args[0] as i32));
        }
        _ => return None,
    }))
}
