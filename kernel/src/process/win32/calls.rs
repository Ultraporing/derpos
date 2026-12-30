//! The call of a 32 bit program's stub into the 64 bit Windows layer.

use super::stubs::MISSING;
use super::table::FUNCTIONS;
use super::*;
use crate::process::winapi;

/// ERROR_NOT_SUPPORTED
pub(super) const NOT_SUPPORTED: u32 = 50;
/// FILE_FLAG_OVERLAPPED
const OVERLAPPED: u32 = 0x4000_0000;
/// The functions whose first argument is a handle.
const HANDLES: &[&str] = &[
    "CloseHandle",
    "SetEvent",
    "ResetEvent",
    "ReleaseMutex",
    "ReleaseSemaphore",
    "WaitForSingleObject",
    "GetExitCodeThread",
    "ResumeThread",
    "SuspendThread",
    "SetThreadPriority",
    "GetThreadPriority",
];

fn read32(p: &mut Process, address: u64) -> Option<u32> {
    // SAFETY: four readable bytes of the program, checked
    p.accessible(BASE + address, 4, false).then(|| unsafe { ((BASE + address) as *const u32).read_unaligned() })
}

/// Runs the function of stub `number` with the program's stack at `esp`: Ok is its result, Err ends the program.
pub(super) fn call(p: &mut Process, number: u32, esp: u64) -> Result<u64, i32> {
    let Some(function) = FUNCTIONS.get(number as usize) else {
        let missing = p.win32.as_ref().and_then(|w| w.loader.stubs.names.get(number.wrapping_sub(MISSING) as usize));
        let name = missing.cloned().unwrap_or_default();
        console::print_for(p.output_terminal, &alloc::format!("\nthe Windows function {name} is not implemented\n"));
        return Err(127);
    };
    let mut args = [0u64; 8];
    for (i, value) in args.iter_mut().take(function.arguments as usize).enumerate() {
        let Some(v) = read32(p, esp + 4 + i as u64 * 4) else {
            println!("win32: the stack of the program is gone");
            return Err(255);
        };
        let pointer = function.pointers >> i & 1 != 0 && v != 0;
        *value = v as u64 + if pointer { BASE } else { 0 };
    }
    if HANDLES.contains(&function.name) {
        args[0] = threads::handle(args[0]);
    }
    if let Some(answer) = local::call(p, function.name, &args) {
        keep_error(p);
        return answer;
    }
    match function.name {
        // the structures of overlapped I/O and of security differ between 32 and 64 bits
        "ReadFile" | "WriteFile" if args[4] != 0 => return Ok(refuse(p, 0)),
        "CreateFileA" | "CreateFileW" => {
            if args[5] as u32 & OVERLAPPED != 0 {
                return Ok(refuse(p, u32::MAX as u64));
            }
            args[3] = 0;
        }
        "CreateDirectoryA" => args[1] = 0,
        // (handle, distance low, distance high, &position, method)
        "SetFilePointerEx" => args = [args[0], args[1] | args[2] << 32, args[3], args[4], 0, 0, 0, 0],
        // the program's own file may be asked for by its base
        "GetModuleFileNameW" if p.win32.as_ref().is_some_and(|w| w.image as u64 == args[0]) => args[0] = 0,
        _ => {}
    }
    // the fifth and later arguments, where `stack_argument` of the 64 bit layer looks for them; each thread has its
    // own place, and only functions that have such arguments write there
    let teb = task::gs_base();
    let rsp = if teb == BASE + TEB { BASE + FRAME } else { teb + PAGE };
    let count = (function.arguments as usize).saturating_sub(4);
    for (i, value) in args[4..4 + count].iter().enumerate() {
        p.store_qword(rsp + 0x28 + i as u64 * 8, *value);
    }
    let result = winapi::call32(p, rsp, function.name, [args[0], args[1], args[2], args[3]]);
    keep_error(p);
    result
}

/// LastErrorValue of the 32 bit block, for programs that read it themselves.
pub(super) fn keep_error(p: &mut Process) {
    let teb = task::gs_base();
    let error = p.peek32(teb + 0x68);
    p.store_dword(teb + 0x34, error);
}

fn refuse(p: &mut Process, result: u64) -> u64 {
    p.set_error(NOT_SUPPORTED);
    keep_error(p);
    result
}
