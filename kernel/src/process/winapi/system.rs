//! Functions the C runtime of an installed Windows (`ucrtbase.dll`) needs from the system: critical sections,
//! locale and code page questions, lists. Text is UTF-8 and the locale is the invariant one.

use super::*;
use core::sync::atomic::{AtomicU64, Ordering};

/// CRITICAL_SECTION: 40 bytes; the owner at offset 16, the number of times it was entered at offset 12.
const SECTION: u64 = 40;
const OWNER: u64 = 16;
const COUNT: u64 = 12;

/// Takes the section if it is free or already this thread's. Atomic: these calls run without the process lock.
fn try_enter(p: &mut Process, section: u64) -> bool {
    if section % 8 != 0 || !p.accessible(section, SECTION, true) {
        return true; // nothing to wait for
    }
    let me = task::current_tid() as u64 + 1;
    // SAFETY: eight aligned, writable bytes of the program's memory
    let owner = unsafe { AtomicU64::from_ptr((section + OWNER) as *mut u64) };
    match owner.compare_exchange(0, me, Ordering::Acquire, Ordering::Relaxed) {
        Err(current) if current != me => false,
        _ => {
            let count = p.peek32(section + COUNT);
            p.store_dword(section + COUNT, count.wrapping_add(1));
            true
        }
    }
}

fn leave(p: &mut Process, section: u64) {
    if section % 8 != 0 || !p.accessible(section, SECTION, true) {
        return;
    }
    let count = p.peek32(section + COUNT).saturating_sub(1);
    p.store_dword(section + COUNT, count);
    if count == 0 {
        // SAFETY: as in `try_enter`
        unsafe { AtomicU64::from_ptr((section + OWNER) as *mut u64) }.store(0, Ordering::Release);
    }
}

/// What the programs are told they run on: Windows 10, 22H2.
const MAJOR: u32 = 10;
const BUILD: u32 = 19045;

impl Process {
    /// `SleepConditionVariableCS`: the section is left while the thread sleeps and entered again after.
    pub(super) fn sleep_on_section(&mut self, condition: u64, section: u64, milliseconds: u64) -> bool {
        if !self.accessible(condition, 4, true) || !self.accessible(section, SECTION, true) {
            self.set_error(87);
            return false;
        }
        let seen = self.peek32(condition) as u64;
        leave(self, section);
        let result = self.futex_wait_until(condition, seen, deadline_in(milliseconds));
        while !try_enter(self, section) && !self.interrupted() {
            task::yield_now();
        }
        if result == ETIMEDOUT {
            self.set_error(1460);
            return false;
        }
        true
    }

    /// `GetVersionEx`: an OSVERSIONINFO (without its service pack text, or the EX form behind it).
    pub(super) fn windows_version(&mut self, info: u64, wide: bool) -> bool {
        let size = self.peek32(info) as u64;
        let short = if wide { 276 } else { 148 };
        if (size != short && size != short + 8) || !self.accessible(info, size, true) {
            self.set_error(122);
            return false;
        }
        // SAFETY: just checked
        unsafe { core::ptr::write_bytes((info + 4) as *mut u8, 0, size as usize - 4) }
        for (offset, value) in [(4, MAJOR), (12, BUILD), (16, 2)] {
            self.store_dword(info + offset, value);
        }
        if size > short && self.accessible(info + short + 6, 1, true) {
            // SAFETY: inside the range checked above; wProductType: a workstation
            unsafe { ((info + short + 6) as *mut u8).write(1) }
        }
        true
    }
}

pub(super) fn call(p: &mut Process, _rsp: u64, name: &str, a: [u64; 4]) -> Done {
    match name {
        "InitializeCriticalSection" | "InitializeCriticalSectionAndSpinCount" | "InitializeCriticalSectionEx" => {
            if p.accessible(a[0], SECTION, true) {
                // SAFETY: just checked
                unsafe { core::ptr::write_bytes(a[0] as *mut u8, 0, SECTION as usize) }
            }
            Done::Return(1)
        }
        "DeleteCriticalSection" => Done::Return(0),
        "EnterCriticalSection" => {
            while !try_enter(p, a[0]) && !p.interrupted() {
                task::yield_now();
            }
            Done::Return(0)
        }
        "TryEnterCriticalSection" => Done::Return(u64::from(try_enter(p, a[0]))),
        "LeaveCriticalSection" => {
            leave(p, a[0]);
            Done::Return(0)
        }
        // 1: a file on disk, 2: a character device (the console)
        "GetFileType" => Done::Return(p.file_type(a[0])),
        "GetOEMCP" | "GetConsoleCP" => Done::Return(65001),
        "IsValidCodePage" => Done::Return(u64::from(a[0] == 65001)),
        // CPINFO: the most bytes of a character, the default character, no lead byte ranges
        "GetCPInfo" => {
            if !p.accessible(a[1], 20, true) {
                return Done::Return(0);
            }
            // SAFETY: just checked
            unsafe { core::ptr::write_bytes(a[1] as *mut u8, 0, 20) }
            p.store_dword(a[1], 4);
            p.store_dword(a[1].wrapping_add(4), u32::from(b'?'));
            Done::Return(1)
        }
        "GetEnvironmentStringsW" => Done::Return(p.environment_strings()),
        "FreeEnvironmentStringsW" | "SetStdHandle" | "HeapValidate" => Done::Return(1),
        "GetVersionExA" | "GetVersionExW" => Done::Return(p.windows_version(a[0], name.ends_with('W')) as u64),
        "GetVersion" => Done::Return(u64::from(BUILD) << 16 | u64::from(MAJOR)),
        "SetErrorMode" | "OutputDebugStringW" | "HeapCompact" => Done::Return(0),
        "HeapSize" => Done::Return(p.peek64(a[2].wrapping_sub(16))),
        "GetUserDefaultLCID" => Done::Return(0x7F),
        "IsValidLocale" => Done::Return(u64::from(a[0] == 0x7F || a[0] == 0x409)),
        _ => Done::Next,
    }
}
