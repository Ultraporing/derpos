//! The call of a 32 bit program's stub into the 64 bit Windows layer.

use super::stubs::MISSING;
use super::table;
use super::*;
use crate::gui::native_children::{self as children, CHILD_BASE, LISTBOX};
use crate::gui::native_common::{COMBO, PROGRESS, STATUS};
use crate::gui::native_listview::LISTVIEW;
use crate::gui::native_tabs::TAB;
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
    "GetThreadContext",
    "SetThreadContext",
    "SetThreadPriority",
    "GetThreadPriority",
    "GetExitCodeProcess",
    "TerminateProcess",
    "SetHandleInformation",
    "GetHandleInformation",
    "WaitForSingleObjectEx",
    "GetQueuedCompletionStatus",
    "GetQueuedCompletionStatusEx",
    "PostQueuedCompletionStatus",
];

fn read32(p: &mut Process, address: u64) -> Option<u32> {
    // SAFETY: four readable bytes of the program, checked
    p.accessible(BASE + address, 4, false).then(|| usercopy::read(BASE + address))
}

/// Runs the function of stub `number` with the program's stack at `esp`: Ok is its result, Err ends the program.
pub(super) fn call(p: &mut Process, number: u32, esp: u64) -> Result<u64, i32> {
    let Some(function) = table::get(number) else {
        let missing = p.win32.as_ref().and_then(|w| w.loader.stubs.names.get(number.wrapping_sub(MISSING) as usize));
        let name = missing.cloned().unwrap_or_default();
        console::print_for(p.output_terminal, &alloc::format!("\nthe Windows function {name} is not implemented\n"));
        return Err(127);
    };
    let mut args = [0u64; 16];
    for (i, value) in args.iter_mut().take(function.arguments as usize).enumerate() {
        let Some(v) = read32(p, esp + 4 + i as u64 * 4) else {
            println!("win32: the stack of the program is gone");
            return Err(255);
        };
        let pointer = function.pointers >> i & 1 != 0 && v != 0;
        *value = v as u64 + if pointer { BASE } else { 0 };
    }
    let mut name = function.name;
    // as derpbase.dll does for a 64 bit program: the control of the dialog, then its message
    if name == "SendDlgItemMessageW" {
        let control = winapi::call32(p, BASE + FRAME, "GetDlgItem", [args[0], args[1], 0, 0])?;
        args = core::array::from_fn(|i| match i {
            0 => control,
            1..=3 => args[i + 1],
            _ => 0,
        });
        name = "SendMessageW";
    }
    window_arguments(name, &mut args);
    if HANDLES.contains(&function.name) {
        args[0] = threads::handle(args[0]);
    }
    if let Some(answer) = super::spawn::call(p, name, &args) {
        keep_error(p);
        return Ok(answer);
    }
    let first: [u64; 8] = core::array::from_fn(|i| args[i]);
    if let Some(answer) = local::call(p, name, &first) {
        keep_error(p);
        return answer;
    }
    // of SECURITY_ATTRIBUTES only bInheritHandle counts, and it lies elsewhere in a 32 bit program's
    let mut inherit = false;
    match name {
        // the structures of overlapped I/O and of security differ between 32 and 64 bits
        "ReadFile" | "WriteFile" if args[4] != 0 && !p.socket_handle(args[0]) => return Ok(refuse(p, 0)),
        // (file or -1, port or 0, key, threads)
        "CreateIoCompletionPort" => {
            args[0] = if args[0] == u32::MAX as u64 { u64::MAX } else { args[0] };
            args[1] = threads::handle(args[1]);
        }
        "CreateFileA" | "CreateFileW" => {
            if args[5] as u32 & OVERLAPPED != 0 {
                return Ok(refuse(p, u32::MAX as u64));
            }
            // no pointer of the table: still the program's own address
            inherit = args[3] != 0 && p.peek32(BASE + args[3] + 8) != 0;
            args[3] = 0;
        }
        "CreateDirectoryA" => args[1] = 0,
        // (handle, distance low, distance high, &position, method)
        "SetFilePointerEx" => {
            (args[1], args[2], args[3], args[4]) = (args[1] | args[2] << 32, args[3], args[4], 0);
        }
        // the program's own file may be asked for by its base
        "GetModuleFileNameW" if p.win32.as_ref().is_some_and(|w| w.image as u64 == args[0]) => args[0] = 0,
        _ => {}
    }
    // the fifth and later arguments, where `stack_argument` of the 64 bit layer looks for them; each thread has its
    // own place, and only functions that have such arguments write there
    let teb = task::gs_base();
    let rsp = if teb == BASE + TEB { BASE + FRAME } else { teb + PAGE };
    // SendMessageW has four arguments, also when it came as SendDlgItemMessageW
    let count = if name == function.name { (function.arguments as usize).saturating_sub(4) } else { 0 };
    for (i, value) in args[4..4 + count].iter().enumerate() {
        p.store_qword(rsp + 0x28 + i as u64 * 8, *value);
    }
    // the lists may only be looked at under the process's lock, which functions that wait do not hold: none of those
    // calls back
    let depth = if function.calls_back { locked(p, |w| w.depth()) } else { 0 };
    let result = winapi::call32(p, rsp, name, [args[0], args[1], args[2], args[3]]);
    if let (true, Ok(handle)) = (inherit, result)
        && let Some(descriptor) = p.descriptor_of(handle)
    {
        p.set_inherit(descriptor, true);
    }
    keep_error(p);
    // the stub of such a function goes through a list in any case: one with nothing to call holds the answer
    if function.calls_back
        && let Ok(value) = result
    {
        locked(p, |w| {
            if w.depth() == depth {
                w.begin_answer(value as u32, 0);
            }
        });
    }
    result
}

/// Looks at or changes the lists of calls under the process lock, which the alertable waits run without.
fn locked<T: Default>(p: &mut Process, work: impl Fn(&mut Win32) -> T) -> T {
    let mut result = T::default();
    while !p.with_own(|p| result = p.win32.as_mut().map(&work).unwrap_or_default()) {
        task::yield_now();
    }
    result
}

/// Arguments of user32 that are an address only sometimes, or a number that must keep its sign.
fn window_arguments(name: &str, args: &mut [u64; 16]) {
    match name {
        // the class may be an atom
        "CreateWindowExW" if (BASE..BASE + 0x1_0000).contains(&args[1]) => args[1] -= BASE,
        // a window of -1: the messages posted to the thread only
        "GetMessageW" | "PeekMessageW" if args[1] == u32::MAX as u64 => args[1] = u64::MAX,
        // messages to a control whose lparam is an address: which ones depends on its kind
        "SendMessageW" if args[3] != 0 && (CHILD_BASE..CHILD_BASE + 0x1000_0000).contains(&args[0]) => {
            let pointer = match (children::child_kind(args[0]), args[1]) {
                // LB_ADDSTRING, LB_INSERTSTRING, LB_GETTEXT
                (Some(LISTBOX), 0x180 | 0x181 | 0x189) => true,
                // CB_ADDSTRING, CB_GETLBTEXT, CB_INSERTSTRING, CB_FINDSTRING, CB_SELECTSTRING, CB_FINDSTRINGEXACT
                (Some(COMBO), 0x143 | 0x148 | 0x14A | 0x14C | 0x14D | 0x158) => true,
                // TCM_ADJUSTRECT, TCM_GETITEMW, TCM_SETITEMW, TCM_INSERTITEMW
                (Some(TAB), 0x1328 | 0x133C..=0x133E) => true,
                // LVM_SETITEMSTATE, LVM_GETITEMW, LVM_SETITEMW, LVM_INSERTITEMW, LVM_INSERTCOLUMNW, the item texts
                (Some(LISTVIEW), 0x102B | 0x104B..=0x104D | 0x1061 | 0x1073 | 0x1074) => true,
                // SB_SETPARTS, SB_SETTEXTW, SB_GETTEXTW
                (Some(STATUS), 0x404 | 0x40B | 0x40D) => true,
                // PBM_GETRANGE
                (Some(PROGRESS), 0x407) => true,
                _ => false,
            };
            if pointer {
                args[3] += BASE;
            }
        }
        _ => {}
    }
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
