//! Questions a larger program (a game, an SDL based emulator) asks the system at start-up: folders of the installed
//! Windows, the machine and user name, processors and their masks, priorities, power, disk space, drive letters and
//! small helpers of kernel32 (#34). What DerpOS does not have to decide (priority classes, affinity, execution state)
//! is accepted and remembered, nothing else; every pointer is checked, every text is capped.

use super::*;
use alloc::format;

const BUFFER_OVERFLOW: u32 = 111;
const INSUFFICIENT_BUFFER: u32 = 122;
const INVALID_HANDLE: u32 = 6;
const INVALID_PARAMETER: u32 = 87;
/// Longest text read from a program.
const TEXT_LIMIT: u64 = 4096;
const NORMAL_PRIORITY_CLASS: u32 = 0x20;
/// What the machine and the user are called when the installation does not say.
const COMPUTER: &str = "DERPOS";
const USER: &str = "user";

impl Process {
    /// A NUL terminated narrow string (UTF-8: the code page is 65001).
    pub(super) fn cstr(&mut self, address: u64, limit: u64) -> Option<String> {
        let mut bytes = Vec::new();
        for i in 0..limit {
            let physical = self.translate(address.checked_add(i)?, false)?;
            match unsafe { (physical as *const u8).read() } {
                0 => return Some(String::from_utf8_lossy(&bytes).into_owned()),
                b => bytes.push(b),
            }
        }
        None
    }

    /// The raw bytes of a NUL terminated string, without the NUL and without any recoding.
    pub(super) fn cbytes(&mut self, address: u64, limit: u64) -> Option<Vec<u8>> {
        let mut bytes = Vec::new();
        for i in 0..limit {
            let physical = self.translate(address.checked_add(i)?, false)?;
            match unsafe { (physical as *const u8).read() } {
                0 => return Some(bytes),
                b => bytes.push(b),
            }
        }
        None
    }

    /// `put_wide` for narrow text: the bytes written without the NUL, or the bytes needed with it.
    pub(super) fn put_narrow(&mut self, address: u64, capacity: u64, text: &str) -> u64 {
        let needed = text.len() as u64 + 1;
        if address == 0 || capacity < needed || !self.accessible(address, needed, true) {
            return needed;
        }
        // SAFETY: the range was checked, `text` lies in kernel memory
        unsafe {
            core::ptr::copy_nonoverlapping(text.as_ptr(), address as *mut u8, text.len());
            ((address + text.len() as u64) as *mut u8).write(0);
        }
        needed - 1
    }

    fn put_chars(&mut self, wide: bool, address: u64, capacity: u64, text: &str) -> u64 {
        if wide { self.put_wide(address, capacity, text) } else { self.put_narrow(address, capacity, text) }
    }

    /// The folder of Windows on the installation the program belongs to.
    fn windows_folder(&mut self) -> String {
        self.variable("SystemRoot").unwrap_or_else(|| String::from("C:\\Windows"))
    }

    /// The processors, as the mask of the first (and only) group.
    fn processor_mask(&self) -> u64 {
        let cpus = task::cpus().len().clamp(1, 64);
        if cpus >= 64 { u64::MAX } else { (1u64 << cpus) - 1 }
    }

    /// `GetComputerName` and `GetUserName`: the size is in and out, in characters.
    fn put_name(&mut self, wide: bool, buffer: u64, size: u64, name: &str, with_nul: bool) -> Done {
        if !self.accessible(size, 4, true) {
            self.win_error = INVALID_PARAMETER;
            return Done::Return(0);
        }
        let capacity = u64::from(self.peek32(size));
        let needed = name.chars().count() as u64 + 1;
        if capacity < needed {
            self.store_dword(size, needed as u32);
            self.win_error = if with_nul { INSUFFICIENT_BUFFER } else { BUFFER_OVERFLOW };
            return Done::Return(0);
        }
        self.put_chars(wide, buffer, capacity, name);
        self.store_dword(size, needed as u32 - u32::from(!with_nul));
        Done::Return(1)
    }

    /// `GetLogicalDriveStrings`: `C:\` and a NUL for each drive, one more NUL at the end.
    fn drive_strings(&mut self, wide: bool, capacity: u64, buffer: u64) -> u64 {
        let mask = self.drive_mask();
        let mut text = String::new();
        for letter in 0..26u8 {
            if mask & (1 << letter) != 0 {
                text.push_str(&format!("{}:\\\0", (b'A' + letter) as char));
            }
        }
        let length = text.len() as u64; // the NULs of the drives are counted, the last one is the end
        let unit = if wide { 2 } else { 1 };
        if capacity < length + 1 || !self.accessible(buffer, (length + 1) * unit, true) {
            return length + 1;
        }
        for (i, b) in text.bytes().chain(core::iter::once(0)).enumerate() {
            // SAFETY: the range was checked
            unsafe {
                if wide {
                    (buffer as *mut u16).add(i).write_unaligned(u16::from(b));
                } else {
                    (buffer as *mut u8).add(i).write(b);
                }
            }
        }
        length
    }
}

/// MulDiv: `a * b / c` rounded to the nearest, -1 for a zero divisor or a result that does not fit.
fn mul_div(a: i32, b: i32, c: i32) -> i32 {
    if c == 0 {
        return -1;
    }
    let (product, divisor) = (i64::from(a) * i64::from(b), i64::from(c));
    let negative = (product < 0) != (divisor < 0);
    let (product, divisor) = (product.unsigned_abs(), divisor.unsigned_abs());
    let quotient = (product + divisor / 2) / divisor;
    let signed = if negative { -(quotient as i128) } else { quotient as i128 };
    i32::try_from(signed).unwrap_or(-1)
}

/// What the programs are told they run on, as the fields `VerifyVersionInfo` compares: major, minor, build,
/// platform, service pack major and minor.
const VERSION: [u32; 6] = [10, 0, 19045, 2, 0, 0];
const VERSION_FIELDS: [u32; 6] = [0x2, 0x1, 0x4, 0x8, 0x20, 0x10]; // the type mask bit of each

/// `VerSetConditionMask`: three bits per kind of field.
fn set_condition(mask: u64, kinds: u32, condition: u64) -> u64 {
    (0..8).filter(|bit| kinds & (1 << bit) != 0).fold(mask, |m, bit| m | (condition & 7) << (3 * bit))
}

/// Does `value` stand in `condition` (1 equal, 2 greater, 3 greater or equal, 4 less, 5 less or equal) to `wanted`?
fn relation(value: u32, wanted: u32, condition: u64) -> bool {
    match condition {
        1 => value == wanted,
        2 => value > wanted,
        3 => value >= wanted,
        4 => value < wanted,
        5 => value <= wanted,
        _ => false,
    }
}

/// `VerifyVersionInfo` against `VERSION`: major, minor and the service pack are compared as one number when their
/// relation is not "equal" (a later major version satisfies "6.1 or later"), build and platform on their own.
/// The suite and the product type are not checked.
fn version_fits(wanted: [u32; 6], kinds: u32, mask: u64) -> bool {
    let condition = |field: usize| {
        let bit = VERSION_FIELDS[field].trailing_zeros();
        (mask >> (3 * bit)) & 7
    };
    let asked = |field: usize| kinds & VERSION_FIELDS[field] != 0;
    // major, minor, service pack major and minor in turn: a field that differs decides when its relation is not equal
    for field in [0, 1, 4, 5] {
        if !asked(field) {
            continue;
        }
        let (value, goal, how) = (VERSION[field], wanted[field], condition(field));
        if value != goal && how != 1 {
            if !relation(value, goal, how) {
                return false;
            }
            break;
        }
        if !relation(value, goal, how) {
            return false;
        }
    }
    [2, 3].iter().all(|&field| !asked(field) || relation(VERSION[field], wanted[field], condition(field)))
}

/// How many of the bytes the program's pointers name may be read or written: IsBadReadPtr and IsBadWritePtr say
/// "bad" (1) for anything not fully accessible; an empty range is never bad.
fn bad_pointer(p: &mut Process, address: u64, size: u64, write: bool) -> u64 {
    u64::from(size != 0 && !p.accessible(address, size, write))
}

pub(super) fn call(p: &mut Process, rsp: u64, name: &str, a: [u64; 4]) -> Done {
    let wide = name.ends_with('W');
    let fail = |p: &mut Process, error: u32| {
        p.win_error = error;
        Done::Return(0)
    };
    let yes = Done::Return(1);
    match name {
        "GetSystemDirectoryA" | "GetSystemDirectoryW" => {
            let folder = format!("{}\\system32", p.windows_folder());
            Done::Return(p.put_chars(wide, a[0], a[1], &folder))
        }
        "GetWindowsDirectoryA" | "GetWindowsDirectoryW" => {
            let folder = p.windows_folder();
            Done::Return(p.put_chars(wide, a[0], a[1], &folder))
        }
        "GetEnvironmentVariableA" => {
            let Some(value) = p.cstr(a[0], TEXT_LIMIT).and_then(|n| p.variable(&n)) else { return fail(p, 203) };
            Done::Return(p.put_narrow(a[1], a[2], &value))
        }
        "GetComputerNameA" | "GetComputerNameW" => p.put_name(wide, a[0], a[1], COMPUTER, false),
        "GetUserNameA" | "GetUserNameW" => {
            let user = p.variable("USERNAME").unwrap_or_else(|| String::from(USER));
            p.put_name(wide, a[0], a[1], &user, true)
        }
        "GetLogicalDriveStringsA" | "GetLogicalDriveStringsW" => Done::Return(p.drive_strings(wide, a[0], a[1])),
        // a 64 bit program on a 64 bit Windows is no WOW64 process
        "IsWow64Process" => {
            p.store_dword(a[1], 0);
            yes
        }
        "Wow64DisableWow64FsRedirection" => {
            p.store_qword(a[0], 0);
            yes
        }
        "Wow64RevertWow64FsRedirection" => yes,
        "GetCurrentProcessorNumber" => Done::Return(task::current_cpu() as u64),
        // the group is 0, or all of them
        "GetActiveProcessorCount" | "GetMaximumProcessorCount" => match a[0] & 0xFFFF {
            0 | 0xFFFF => Done::Return(task::cpus().len() as u64),
            _ => fail(p, INVALID_PARAMETER),
        },
        "GetActiveProcessorGroupCount" | "GetMaximumProcessorGroupCount" => yes,
        "GetProcessId" => match p.process_handle(a[0]) {
            Some(id) => Done::Return(u64::from(id)),
            None => fail(p, INVALID_HANDLE),
        },
        // GetProcessAffinityMask(process, &process mask, &system mask)
        "GetProcessAffinityMask" => {
            let mask = p.processor_mask();
            p.store_qword(a[1], mask);
            p.store_qword(a[2], mask);
            yes
        }
        // nothing is pinned: a mask has to name a processor that exists
        "SetProcessAffinityMask" if a[1] != 0 && a[1] & !p.processor_mask() == 0 => yes,
        "SetProcessAffinityMask" => fail(p, INVALID_PARAMETER),
        // SetThreadAffinityMask gives the old mask back
        "SetThreadAffinityMask" if a[1] != 0 && a[1] & !p.processor_mask() == 0 => Done::Return(p.processor_mask()),
        "SetThreadAffinityMask" => fail(p, INVALID_PARAMETER),
        "SetThreadIdealProcessor" | "SetThreadIdealProcessorEx" => Done::Return(0),
        "SetPriorityClass" => {
            p.winx.priority_class = a[1] as u32;
            yes
        }
        "GetPriorityClass" => Done::Return(match p.winx.priority_class {
            0 => u64::from(NORMAL_PRIORITY_CLASS),
            class => u64::from(class),
        }),
        "SetProcessPriorityBoost" | "SetThreadPriorityBoost" | "SetThreadInformation" | "SetProcessInformation" => yes,
        // the state before: only the "stay" flag
        "SetThreadExecutionState" => Done::Return(0x8000_0000),
        "SetDllDirectoryA" | "SetDllDirectoryW" | "SetDefaultDllDirectories" | "RemoveDllDirectory" => yes,
        "AddDllDirectory" => Done::Return(1),
        "VirtualLock" | "VirtualUnlock" | "FlushInstructionCache" | "SetProcessWorkingSetSize" | "CancelIo" => yes,
        "SetHandleCount" => Done::Return(a[0]),
        "GetLargePageMinimum" => Done::Return(0),
        "GetProcessWorkingSetSize" => {
            p.store_qword(a[1], 204_800);
            p.store_qword(a[2], 1_413_120);
            yes
        }
        "IsBadReadPtr" => Done::Return(bad_pointer(p, a[0], a[1], false)),
        "IsBadWritePtr" => Done::Return(bad_pointer(p, a[0], a[1], true)),
        "MulDiv" => Done::Return(mul_div(a[0] as i32, a[1] as i32, a[2] as i32) as u32 as u64),
        "IsDBCSLeadByte" | "IsDBCSLeadByteEx" => Done::Return(0),
        "GetThreadLocale" | "GetSystemDefaultLCID" => Done::Return(0x409),
        "SetThreadLocale" => yes,
        "GetSystemDefaultLangID"
        | "GetUserDefaultLangID"
        | "GetUserDefaultUILanguage"
        | "GetSystemDefaultUILanguage" => Done::Return(0x409),
        // lstrcpyA(to, from), lstrcpynA(to, from, count), lstrcatA(to, from): the program asks for the copy
        "lstrcpyA" | "lstrcpynA" | "lstrcatA" => {
            let Some(mut from) = p.cbytes(a[1], 1 << 16) else { return fail(p, INVALID_PARAMETER) };
            let at = if name == "lstrcatA" {
                let Some(old) = p.cbytes(a[0], 1 << 16) else { return fail(p, INVALID_PARAMETER) };
                a[0] + old.len() as u64
            } else {
                a[0]
            };
            if name == "lstrcpynA" {
                // at most count - 1 bytes and the NUL
                from.truncate((a[2] as u32 as usize).saturating_sub(1));
                if a[2] as u32 == 0 {
                    return fail(p, INVALID_PARAMETER);
                }
            }
            from.push(0);
            if at == 0 || !p.accessible(at, from.len() as u64, true) {
                return fail(p, INVALID_PARAMETER);
            }
            // SAFETY: the range was checked, `from` lies in kernel memory
            unsafe { core::ptr::copy_nonoverlapping(from.as_ptr(), at as *mut u8, from.len()) }
            Done::Return(a[0])
        }
        // GetSystemPowerStatus: on mains power, no battery
        "GetSystemPowerStatus" => {
            if !p.accessible(a[0], 12, true) {
                return fail(p, INVALID_PARAMETER);
            }
            let mut status = [0u8; 12];
            status[0] = 1; // ACLineStatus: online
            status[1] = 128; // BatteryFlag: no system battery
            status[2] = 255; // BatteryLifePercent: unknown
            status[4..8].copy_from_slice(&u32::MAX.to_le_bytes()); // BatteryLifeTime: unknown
            status[8..12].copy_from_slice(&u32::MAX.to_le_bytes()); // BatteryFullLifeTime: unknown
            // SAFETY: just checked
            unsafe { core::ptr::copy_nonoverlapping(status.as_ptr(), a[0] as *mut u8, 12) }
            yes
        }
        // GetSystemTimeAdjustment(&adjustment, &increment, &disabled): the clock runs at 15.625 ms steps, unadjusted
        "GetSystemTimeAdjustment" => {
            p.store_dword(a[0], 156_250);
            p.store_dword(a[1], 156_250);
            p.store_dword(a[2], 1);
            yes
        }
        // GetProcessTimes(process, &created, &exited, &kernel, &user): all the time counts as the program's own
        "GetProcessTimes" | "GetThreadTimes" => {
            if name == "GetProcessTimes" && p.process_handle(a[0]).is_none() {
                return fail(p, INVALID_HANDLE);
            }
            let arguments = [a[1], a[2], a[3], p.stack_argument(rsp, 0)];
            p.store_qword(arguments[0], 0);
            p.store_qword(arguments[1], 0);
            p.store_qword(arguments[2], 0);
            p.store_qword(arguments[3], cpu::ticks() * (10_000_000 / cpu::TIMER_HZ));
            yes
        }
        // GetDiskFreeSpaceEx(folder, &available, &total, &free): a roomy disk, like GetDiskFreeSpace
        "GetDiskFreeSpaceExA" | "GetDiskFreeSpaceExW" => {
            p.store_qword(a[1], 4 << 30);
            p.store_qword(a[2], 8 << 30);
            p.store_qword(a[3], 4 << 30);
            yes
        }
        "VerSetConditionMask" => Done::Return(set_condition(a[0], a[1] as u32, a[2])),
        // VerifyVersionInfoW(&OSVERSIONINFOEXW, kinds, condition mask)
        "VerifyVersionInfoW" => {
            if !p.accessible(a[0], 284, false) {
                return fail(p, INVALID_PARAMETER);
            }
            let (major, minor, build, platform) =
                (p.peek32(a[0] + 4), p.peek32(a[0] + 8), p.peek32(a[0] + 12), p.peek32(a[0] + 16));
            let (sp_major, sp_minor) = (u32::from(p.peek32(a[0] + 276) as u16), p.peek32(a[0] + 276) >> 16);
            let fits = version_fits([major, minor, build, platform, sp_major, sp_minor], a[1] as u32, a[2]);
            if !fits {
                p.win_error = 1150; // ERROR_OLD_WIN_VERSION
            }
            Done::Return(u64::from(fits))
        }
        "RtlGetVersion" => Done::Return(if p.windows_version(a[0], true) { 0 } else { 0xC000_000D }),
        _ => Done::Next,
    }
}

pub(super) fn selftest() -> bool {
    let at_least = |major, minor| version_fits([major, minor, 0, 0, 0, 0], 0x3, set_condition(0, 0x3, 3));
    at_least(6, 1)
        && at_least(10, 0)
        && !at_least(10, 1)
        && !at_least(11, 0)
        && version_fits([10, 0, 0, 0, 0, 0], 0x2, set_condition(0, 0x2, 1))
        && !version_fits([6, 0, 0, 0, 0, 0], 0x2, set_condition(0, 0x2, 1))
        && !version_fits([99, 0, 0, 0, 0, 0], 0x2, set_condition(0, 0x2, 3))
        && mul_div(10, 3, 4) == 8
        && mul_div(-10, 3, 4) == -8
        && mul_div(10, -3, -4) == 8
        && mul_div(1, 1, 0) == -1
        && mul_div(i32::MAX, 2, 1) == -1
        && mul_div(i32::MIN, 1, 1) == i32::MIN
        && mul_div(1, 1, 2) == 1
        && mul_div(-1, 1, 2) == -1
}
