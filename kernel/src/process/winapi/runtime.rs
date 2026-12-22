//! The C runtime, process, time and memory functions.

use super::*;

pub(super) fn call(p: &mut Process, rsp: u64, name: &str, a: [u64; 4]) -> Done {
    let ok = |condition: bool, p: &mut Process| {
        p.win_error = if condition { 0 } else { 5 };
        Done::Return(condition as u64)
    };
    let none = Done::Return(0);
    match name {
        "ExitProcess" | "exit" | "_exit" => Done::Exit(a[0] as i32),
        // a few features the C runtime asks about: SSE2 and the ones every x86-64 CPU has; no fast fail
        "IsProcessorFeaturePresent" => Done::Return(matches!(a[0], 6 | 10 | 12 | 13 | 14) as u64),
        "GetStartupInfoW" | "GetStartupInfoA" => {
            if p.accessible(a[0], 104, true) {
                unsafe { core::ptr::write_bytes(a[0] as *mut u8, 0, 104) }
                p.store_dword(a[0], 104);
            }
            none
        }
        "EncodePointer" | "DecodePointer" => Done::Return(a[0]),
        "GetEnvironmentVariableW" => Done::Return(p.environment_variable(a[0], a[1], a[2])),
        "SetEnvironmentVariableA" | "SetEnvironmentVariableW" | "SetCurrentDirectoryA" | "SetCurrentDirectoryW" => {
            let wide = name.ends_with('W');
            let text = p.text_of(a[0], -1, wide);
            let result = match (name.starts_with("SetEnv"), text) {
                (_, None) => Err(87),
                (true, Some(n)) => match a[1] {
                    0 => p.set_variable(&n, None),
                    value => match p.text_of(value, -1, wide) {
                        Some(v) => p.set_variable(&n, Some(&v)),
                        None => Err(87),
                    },
                },
                (false, Some(n)) => p.set_current_folder(&n),
            };
            p.win_error = result.err().unwrap_or(0);
            Done::Return(u64::from(result.is_ok()))
        }
        "ExpandEnvironmentStringsW" => Done::Return(p.expand_environment(a[0], a[1], a[2])),
        "GetCommandLineA" => Done::Return(p.cmdline),
        "GetCommandLineW" => Done::Return(SCRATCH + 0x800),
        "GetLastError" => Done::Return(p.win_error as u64),
        "SetLastError" => {
            p.win_error = a[0] as u32;
            none
        }
        // VirtualAlloc(address, size, type, protection)
        "HeapFree" | "free" => Done::Return(1),
        "GetProcessHeap" => Done::Return(0x1000),
        "HeapAlloc" => Done::Return(p.heap_alloc(a[2])),
        "malloc" => Done::Return(p.heap_alloc(a[0])),
        // the heap gives every page out once, so that new memory is always zero
        "calloc" => Done::Return(a[0].checked_mul(a[1]).map_or(0, |size| p.heap_alloc(size))),
        "abort" => Done::Exit(0xC000_0409_u32 as i32),
        // HeapReAlloc(heap, flags, memory, size)
        "HeapReAlloc" => {
            let old = if a[2] >= 16 && p.accessible(a[2] - 16, 8, false) {
                unsafe { ((a[2] - 16) as *const u64).read_unaligned() }
            } else {
                0
            };
            let new = p.heap_alloc(a[3]);
            if new != 0 && a[2] != 0 {
                let n = old.min(a[3]);
                if p.accessible(a[2], n, false) && p.accessible(new, n, true) {
                    unsafe { core::ptr::copy_nonoverlapping(a[2] as *const u8, new as *mut u8, n as usize) }
                }
            }
            Done::Return(new)
        }
        "GetTickCount" => Done::Return(cpu::ticks() * 1000 / cpu::TIMER_HZ),
        "QueryPerformanceCounter" => {
            p.store_qword(a[0], cpu::ticks() * 10_000);
            Done::Return(1)
        }
        "QueryPerformanceFrequency" => {
            p.store_qword(a[0], 1_000_000);
            Done::Return(1)
        }
        "GetSystemTimeAsFileTime" | "GetSystemTimePreciseAsFileTime" => {
            p.store_qword(a[0], crate::clock::unix_time() * 10_000_000 + 116_444_736_000_000_000);
            none
        }
        "Sleep" | "SleepEx" => {
            let until = cpu::ticks() + (a[0] & 0xFFFF_FFFF).min(3_600_000) * cpu::TIMER_HZ / 1000;
            while cpu::ticks() < until && !p.interrupted() {
                task::sleep(1);
            }
            none
        }
        "SwitchToThread" => {
            task::yield_now();
            Done::Return(1)
        }
        "GetCurrentProcessId" => Done::Return(p.id as u64),
        "GetCurrentThreadId" => Done::Return(task::current_tid() as u64),
        "GetCurrentProcess" => Done::Return(u64::MAX),
        "GetCurrentThread" => Done::Return(u64::MAX - 1),
        "lstrlenW" | "wcslen" => {
            let mut n = 0;
            while n < 1 << 20
                && p.accessible(a[0] + n * 2, 2, false)
                && unsafe { ((a[0] + n * 2) as *const u16).read_unaligned() } != 0
            {
                n += 1;
            }
            Done::Return(n)
        }
        "memcmp" => {
            if !p.accessible(a[0], a[2], false) || !p.accessible(a[1], a[2], false) {
                return none;
            }
            let (x, y) = unsafe {
                (
                    core::slice::from_raw_parts(a[0] as *const u8, a[2] as usize),
                    core::slice::from_raw_parts(a[1] as *const u8, a[2] as usize),
                )
            };
            Done::Return(
                x.iter().zip(y).find(|(x, y)| x != y).map_or(0, |(x, y)| (*x as i32 - *y as i32) as u32 as u64),
            )
        }
        // WideCharToMultiByte(codepage, flags, wide, units, narrow, bytes, default, &used)
        "WideCharToMultiByte" => {
            let (units, narrow, capacity) = (a[3] as i32, p.stack_argument(rsp, 0), p.stack_argument(rsp, 1) as i32);
            let text = if units < 0 {
                p.wide(a[2], 1 << 16)
            } else if p.accessible(a[2], units as u64 * 2, false) {
                Some(String::from_utf16_lossy(unsafe {
                    core::slice::from_raw_parts(a[2] as *const u16, units as usize)
                }))
            } else {
                None
            };
            let Some(mut text) = text else { return none };
            if units < 0 {
                text.push('\0');
            }
            let bytes = text.as_bytes();
            if capacity == 0 {
                return Done::Return(bytes.len() as u64);
            }
            if bytes.len() > capacity as usize || !p.accessible(narrow, bytes.len() as u64, true) {
                p.win_error = 122;
                return none;
            }
            unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), narrow as *mut u8, bytes.len()) }
            Done::Return(bytes.len() as u64)
        }
        // MultiByteToWideChar(codepage, flags, narrow, bytes, wide, units)
        "MultiByteToWideChar" => {
            let (bytes, wide, capacity) = (a[3] as i32, p.stack_argument(rsp, 0), p.stack_argument(rsp, 1) as i32);
            let length = if bytes < 0 {
                let mut n = 0;
                while n < 1 << 16 && p.accessible(a[2] + n, 1, false) && unsafe { *((a[2] + n) as *const u8) } != 0 {
                    n += 1;
                }
                n + 1
            } else {
                bytes as u64
            };
            if !p.accessible(a[2], length, false) {
                return none;
            }
            let text =
                String::from_utf8_lossy(unsafe { core::slice::from_raw_parts(a[2] as *const u8, length as usize) })
                    .into_owned();
            let units: Vec<u16> = text.encode_utf16().collect();
            if capacity == 0 {
                return Done::Return(units.len() as u64);
            }
            if units.len() > capacity as usize || !p.accessible(wide, units.len() as u64 * 2, true) {
                p.win_error = 122;
                return none;
            }
            for (i, u) in units.iter().enumerate() {
                unsafe { (wide as *mut u16).add(i).write_unaligned(*u) }
            }
            Done::Return(units.len() as u64)
        }
        // GetConsoleMode: no handle is a console, so programs write with WriteFile
        "GetConsoleMode" => ok(false, p),
        "GetConsoleOutputCP" | "GetACP" => Done::Return(65001),
        "SetFileTime" => Done::Return(1),
        // derpbase.dll found no handler for a CPU fault: the details are the four words the kernel wrote after the record
        "DerpFaultStopped" => {
            let word = |p: &mut Process, i: u64| p.read_qword(a[0].wrapping_add(i * 8)).unwrap_or(0);
            let (vector, error, rip, address) = (word(p, 0), word(p, 1), word(p, 2), word(p, 3));
            super::super::report_stop(vector, error, rip, address);
            Done::Exit(139)
        }
        "IsThreadAFiber" | "IsDebuggerPresent" => none,
        "SetThreadStackGuarantee" => Done::Return(1),
        "_resetstkoflw" => Done::Return(p.rearm_stack(rsp) as u64),
        "InitializeSListHead" => {
            if p.accessible(a[0], 16, true) {
                unsafe { core::ptr::write_bytes(a[0] as *mut u8, 0, 16) }
            }
            none
        }
        "RtlNtStatusToDosError" => Done::Return(5),
        "GetSystemInfo" | "GetNativeSystemInfo" => {
            if p.accessible(a[0], 48, true) {
                let cpus = task::cpus().len();
                let mut info = [0u8; 48];
                info[4..8].copy_from_slice(&4096u32.to_le_bytes());
                info[8..16].copy_from_slice(&0x10000u64.to_le_bytes());
                info[16..24].copy_from_slice(&(END - 0x10000).to_le_bytes());
                info[24..32].copy_from_slice(&((1u64 << cpus.min(63)) - 1).to_le_bytes());
                info[32..36].copy_from_slice(&(cpus as u32).to_le_bytes());
                info[36..40].copy_from_slice(&8664u32.to_le_bytes());
                info[40..44].copy_from_slice(&0x10000u32.to_le_bytes());
                unsafe { core::ptr::copy_nonoverlapping(info.as_ptr(), a[0] as *mut u8, 48) }
            }
            none
        }
        // the C runtime start-up and shut-down
        "__p__commode" => Done::Return(SCRATCH + 0x20),
        "__p___argc" => Done::Return(SCRATCH),
        "__p___argv" => Done::Return(SCRATCH + 8),
        "_get_initial_narrow_environment" => Done::Return(SCRATCH + 0x10),
        "_set_app_type"
        | "_seh_filter_exe"
        | "_configure_narrow_argv"
        | "_initialize_narrow_environment"
        | "_cexit"
        | "_c_exit"
        | "_register_thread_local_exe_atexit_callback"
        | "_register_onexit_function"
        | "_initialize_onexit_table"
        | "_crt_atexit"
        | "__setusermatherr"
        | "_set_fmode"
        | "_configthreadlocale"
        | "_set_new_mode" => none,
        _ => Done::Next,
    }
}
