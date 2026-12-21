//! More of what larger programs and the C runtimes call (#34): interlocked lists, console calls (no handle is a
//! console here, so they fail the way Windows fails for a redirected one), COM start-up (no class is registered) and
//! the random number functions of bcrypt, advapi32 and bcryptprimitives.

use super::*;

const INVALID_HANDLE: u32 = 6;
const ACCESS_DENIED: u32 = 5;
const INVALID_PARAMETER: u32 = 87;
/// REGDB_E_CLASSNOTREG: no COM class is registered.
const CLASS_NOT_REGISTERED: u64 = 0x8004_0154;
const STATUS_INVALID_PARAMETER: u64 = 0xC000_000D;
/// The most random bytes one call gives (it fills the program's memory in pieces, so only the time is bounded).
const RANDOM_LIMIT: u64 = 64 << 20;
/// Largest block of `CoTaskMemAlloc`.
const COM_BLOCK_LIMIT: u64 = 256 << 20;

/// SLIST_HEADER: the depth in the low 16 bits of the first word, the first entry in the second; 16 byte aligned
/// like the entries (a program that breaks that crashes on Windows; here the call does nothing).
fn list_head(p: &mut Process, head: u64, write: bool) -> bool {
    head % 16 == 0 && p.accessible(head, 16, write)
}

impl Process {
    /// `InterlockedPushEntrySList(head, entry)`: the entry that was first is returned.
    fn list_push(&mut self, head: u64, entry: u64) -> u64 {
        if !list_head(self, head, true) || entry % 16 != 0 || !self.accessible(entry, 16, true) {
            return 0;
        }
        let (depth, first) = (self.peek64(head), self.peek64(head + 8));
        self.store_qword(entry, first);
        self.store_qword(head + 8, entry);
        self.store_qword(head, (depth & !0xFFFF) | (depth.wrapping_add(1) & 0xFFFF));
        first
    }

    /// `InterlockedPopEntrySList`: the first entry, 0 for an empty list. A damaged list is emptied.
    fn list_pop(&mut self, head: u64) -> u64 {
        if !list_head(self, head, true) {
            return 0;
        }
        let (depth, first) = (self.peek64(head), self.peek64(head + 8));
        if first == 0 {
            return 0;
        }
        let next = if self.accessible(first, 8, false) { self.peek64(first) } else { 0 };
        self.store_qword(head + 8, next);
        let depth = if next == 0 { 0 } else { (depth & !0xFFFF) | (depth.wrapping_sub(1) & 0xFFFF) };
        self.store_qword(head, depth);
        first
    }

    /// Fills the program's memory with random bytes, piece by piece.
    fn random_fill(&mut self, address: u64, length: u64) -> bool {
        if length > RANDOM_LIMIT || !self.accessible(address, length, true) {
            return false;
        }
        let mut done = 0;
        while done < length {
            let piece = (length - done).min(4096);
            // SAFETY: the whole range was checked
            let out = unsafe { core::slice::from_raw_parts_mut((address + done) as *mut u8, piece as usize) };
            crate::rng::fill(out);
            done += piece;
        }
        true
    }
}

pub(super) fn call(p: &mut Process, rsp: u64, name: &str, a: [u64; 4]) -> Done {
    let fail = |p: &mut Process, error: u32| {
        p.win_error = error;
        Done::Return(0)
    };
    match name {
        "InterlockedPushEntrySList" => Done::Return(p.list_push(a[0], a[1])),
        "InterlockedPopEntrySList" => Done::Return(p.list_pop(a[0])),
        "InterlockedFlushSList" => {
            if !list_head(p, a[0], true) {
                return Done::Return(0);
            }
            let first = p.peek64(a[0] + 8);
            p.store_qword(a[0], 0);
            p.store_qword(a[0] + 8, 0);
            Done::Return(first)
        }
        "QueryDepthSList" => Done::Return(if list_head(p, a[0], false) { p.peek64(a[0]) & 0xFFFF } else { 0 }),

        // no handle is a console: what a program with its output redirected gets
        "GetConsoleScreenBufferInfo"
        | "GetConsoleCursorInfo"
        | "SetConsoleCursorInfo"
        | "SetConsoleCursorPosition"
        | "SetConsoleTextAttribute"
        | "SetConsoleScreenBufferSize"
        | "SetConsoleWindowInfo"
        | "FillConsoleOutputCharacterA"
        | "FillConsoleOutputCharacterW"
        | "FillConsoleOutputAttribute"
        | "ReadConsoleA"
        | "ReadConsoleOutputW"
        | "WriteConsoleOutputW"
        | "SetConsoleTitleA"
        | "SetConsoleTitleW" => fail(p, INVALID_HANDLE),
        "AllocConsole" => fail(p, ACCESS_DENIED),
        "AttachConsole" => fail(p, INVALID_HANDLE),
        "GetConsoleWindow" => Done::Return(0),
        "FreeConsole" | "SetConsoleOutputCP" | "SetConsoleCP" => Done::Return(1),

        "CoInitialize" | "CoInitializeEx" | "CoUninitialize" | "CoTaskMemFree" => Done::Return(0),
        "CoTaskMemAlloc" => Done::Return(if a[0] <= COM_BLOCK_LIMIT { p.heap_alloc(a[0]) } else { 0 }),
        "CoCreateInstance" => {
            // the interface pointer is the fifth argument, on the stack
            let out = p.stack_argument(rsp, 0);
            p.store_qword(out, 0);
            Done::Return(CLASS_NOT_REGISTERED)
        }

        // ProcessPrng(buffer, length), SystemFunction036 (RtlGenRandom)(buffer, length): the bytes; TRUE
        "ProcessPrng" | "SystemFunction036" => Done::Return(u64::from(p.random_fill(a[0], a[1] & 0xFFFF_FFFF))),
        // BCryptGenRandom(algorithm, buffer, length, flags): the system RNG, or an algorithm handle the program holds
        "BCryptGenRandom" => {
            if a[0] == 0 && a[3] & 2 == 0 {
                return Done::Return(STATUS_INVALID_PARAMETER);
            }
            Done::Return(if p.random_fill(a[1], a[2] & 0xFFFF_FFFF) { 0 } else { STATUS_INVALID_PARAMETER })
        }
        // CryptAcquireContext(&provider, ...): a provider that only makes random numbers
        "CryptAcquireContextA" | "CryptAcquireContextW" => {
            if !p.accessible(a[0], 8, true) {
                return fail(p, INVALID_PARAMETER);
            }
            p.store_qword(a[0], 0x4350);
            Done::Return(1)
        }
        "CryptReleaseContext" => Done::Return(1),
        // CryptGenRandom(provider, length, buffer)
        "CryptGenRandom" if a[0] == 0x4350 => Done::Return(u64::from(p.random_fill(a[2], a[1] & 0xFFFF_FFFF))),
        "CryptGenRandom" => fail(p, INVALID_HANDLE),
        _ => Done::Next,
    }
}
