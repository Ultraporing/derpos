//! Console input records: ReadConsoleInput, PeekConsoleInput, GetNumberOfConsoleInputEvents and
//! FlushConsoleInputBuffer on the standard input. The records (KEY_EVENT_RECORD, and MOUSE_EVENT_RECORD after
//! SetConsoleMode with ENABLE_MOUSE_INPUT) are made by `events.rs` from the program's own keys.

use super::super::events::RECORD_SIZE;
use super::*;

/// Records one call hands over at most.
const RECORDS: usize = 256;
const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_NOACCESS: u32 = 998;
const ERROR_OPERATION_ABORTED: u32 = 995;

impl Process {
    /// Is `handle` the console input: the standard input, not redirected?
    fn console_input(&mut self, handle: u64) -> bool {
        let ok = handle == HANDLE_BASE && self.stdio[0].is_none();
        if !ok {
            self.win_error = ERROR_INVALID_HANDLE;
        }
        ok
    }

    /// ReadConsoleInput (waits for one record) and PeekConsoleInput (does not wait, keeps the records):
    /// `ansi` gives the character as one byte (the A functions).
    fn read_records(&mut self, a: [u64; 4], peek: bool, ansi: bool) -> Done {
        if !self.console_input(a[0]) {
            return Done::Return(0);
        }
        let max = ((a[2] & 0xFFFF_FFFF) as usize).min(RECORDS);
        loop {
            if !self.accessible(a[1], (max * RECORD_SIZE) as u64, true) || !self.accessible(a[3], 4, true) {
                self.win_error = ERROR_NOACCESS;
                return Done::Return(0);
            }
            let records = self.shared.events.records(max, peek);
            if !records.is_empty() || peek || max == 0 {
                for (i, record) in records.iter().enumerate() {
                    let mut record = *record;
                    if ansi && record[0] == 1 {
                        let c = u16::from_le_bytes([record[14], record[15]]);
                        record[14] = if c < 0x80 { c as u8 } else { b'?' };
                        record[15] = 0;
                    }
                    // SAFETY: `accessible` checked that `max` records at `a[1]` are mapped and writable; i < max.
                    unsafe {
                        core::ptr::copy_nonoverlapping(
                            record.as_ptr(),
                            (a[1] as *mut u8).add(i * RECORD_SIZE),
                            RECORD_SIZE,
                        )
                    }
                }
                self.store_dword(a[3], records.len() as u32);
                self.win_error = 0;
                return Done::Return(1);
            }
            if self.interrupted() {
                self.win_error = ERROR_OPERATION_ABORTED;
                return Done::Return(0);
            }
            self.sleep_unlocked(key(&*self.shared.events));
        }
    }
}

pub(super) fn call(p: &mut Process, _rsp: u64, name: &str, a: [u64; 4]) -> Done {
    match name {
        // ReadConsoleInputW/A(handle, records, length, &read)
        "ReadConsoleInputW" => p.read_records(a, false, false),
        "ReadConsoleInputA" => p.read_records(a, false, true),
        "PeekConsoleInputW" => p.read_records(a, true, false),
        "PeekConsoleInputA" => p.read_records(a, true, true),
        // GetNumberOfConsoleInputEvents(handle, &count)
        "GetNumberOfConsoleInputEvents" => {
            if !p.console_input(a[0]) {
                return Done::Return(0);
            }
            if !p.accessible(a[1], 4, true) {
                p.win_error = ERROR_NOACCESS;
                return Done::Return(0);
            }
            let count = p.shared.events.record_count() as u32;
            p.store_dword(a[1], count);
            Done::Return(1)
        }
        // FlushConsoleInputBuffer(handle): the records and what was typed for ReadFile
        "FlushConsoleInputBuffer" => {
            if !p.console_input(a[0]) {
                return Done::Return(0);
            }
            p.shared.events.flush_records();
            p.shared.input.lock().clear();
            Done::Return(1)
        }
        _ => Done::Next,
    }
}
