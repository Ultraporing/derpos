//! What the installed C runtimes (`msvcrt.dll`, `ucrtbase.dll`) import besides the rest: heap management, and calls
//! that have nothing to act on here. Where DerpOS cannot do what is asked, the call fails and says so.

use super::*;

const NOT_IMPLEMENTED: u32 = 120;
const NO_MORE_ITEMS: u32 = 259;

pub(super) fn call(p: &mut Process, rsp: u64, name: &str, a: [u64; 4]) -> Done {
    let fails = |p: &mut Process, error| {
        p.win_error = error;
        Done::Return(0)
    };
    let succeeds = Done::Return(1);
    match name {
        // every heap is the one heap of the process
        "HeapCreate" => Done::Return(0x1000),
        "HeapDestroy" | "HeapSetInformation" => succeeds,
        // HeapQueryInformation(heap, class, buffer, size, &length): the plain heap
        "HeapQueryInformation" => {
            p.store_dword(a[2], 0);
            succeeds
        }
        "HeapWalk" => fails(p, NO_MORE_ITEMS),
        // without a debugger this ends a program on Windows too
        "DebugBreak" => Done::Exit(0x8000_0003_u32 as i32),
        "OutputDebugStringA" => Done::Return(0),
        "Beep" | "LockFile" | "LockFileEx" | "UnlockFile" | "UnlockFileEx" => succeeds,
        // there are no file attributes to set, and no environment of its own
        "SetFileAttributesA" | "SetFileAttributesW" | "SetEnvironmentVariableA" => succeeds,
        "ReadConsoleW" => fails(p, 6),
        "GetDateFormatA" | "GetDateFormatW" | "GetTimeFormatA" | "GetTimeFormatW" => fails(p, NOT_IMPLEMENTED),
        "SetCurrentDirectoryA" | "SetCurrentDirectoryW" => fails(p, NOT_IMPLEMENTED),
        "SetLocalTime" => fails(p, 1314), // the privilege is not held
        "EnumSystemLocalesA" | "EnumSystemLocalesW" => succeeds,
        // GetDiskFreeSpace(root, &sectors per cluster, &bytes per sector, &free clusters, &clusters): a roomy disk
        "GetDiskFreeSpaceW" => {
            let clusters = p.stack_argument(rsp, 0);
            for (at, value) in [(a[1], 8), (a[2], 512), (a[3], 1 << 20), (clusters, 1 << 21)] {
                p.store_dword(at, value);
            }
            succeeds
        }
        "FreeLibraryAndExitThread" => Done::ThreadExit(a[1] as i32),
        "GetModuleFileNameA" => {
            let path = b"C:\\program.exe\0";
            if a[2] < path.len() as u64 || !p.accessible(a[1], path.len() as u64, true) {
                return fails(p, 122);
            }
            // SAFETY: just checked
            unsafe { core::ptr::copy_nonoverlapping(path.as_ptr(), a[1] as *mut u8, path.len()) }
            Done::Return(path.len() as u64 - 1)
        }
        _ => Done::Next,
    }
}
