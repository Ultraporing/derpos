//! `FormatMessageA` and `FormatMessageW` for the messages of system error codes and for strings without inserts.

use super::*;

const ALLOCATE_BUFFER: u32 = 0x100;
const IGNORE_INSERTS: u32 = 0x200;
const FROM_STRING: u32 = 0x400;
const FROM_SYSTEM: u32 = 0x1000;
/// The low byte of the flags: not zero, the text has no line breaks (the trailing one goes, others are spaces).
const MAX_WIDTH_MASK: u32 = 0xFF;

/// The English text of the error codes programs meet most.
fn system_text(code: u32) -> Option<&'static str> {
    Some(match code {
        0 => "The operation completed successfully.",
        1 => "Incorrect function.",
        2 => "The system cannot find the file specified.",
        3 => "The system cannot find the path specified.",
        4 => "The system cannot open the file.",
        5 => "Access is denied.",
        6 => "The handle is invalid.",
        8 => "Not enough memory resources are available to process this command.",
        13 => "The data is invalid.",
        29 => "The system cannot write to the specified device.",
        32 => "The process cannot access the file because it is being used by another process.",
        50 => "The request is not supported.",
        80 => "The file exists.",
        87 => "The parameter is incorrect.",
        109 => "The pipe has been ended.",
        122 => "The data area passed to a system call is too small.",
        123 => "The filename, directory name, or volume label syntax is incorrect.",
        183 => "Cannot create a file when that file already exists.",
        232 => "The pipe is being closed.",
        259 => "No more data is available.",
        487 => "Attempt to access invalid address.",
        998 => "Invalid access to memory location.",
        1006 => "The volume for a file has been externally altered so that the opened file is no longer valid.",
        1132 => "The base address or the file offset specified does not have the proper alignment.",
        _ => return None,
    })
}

/// The text with its trailing line break taken away and the others made spaces.
fn without_breaks(text: &str) -> String {
    let text = text.trim_end_matches(['\r', '\n']);
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' if chars.peek() == Some(&'\n') => {}
            '\r' | '\n' => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

impl Process {
    fn fail_format(&mut self, error: u32) -> Done {
        self.win_error = error;
        Done::Return(0)
    }

    /// Writes `text` with its NUL at `at` if `capacity` units hold it.
    fn put_text(&mut self, at: u64, capacity: u64, text: &str, wide: bool) -> bool {
        if wide {
            let needed = text.encode_utf16().count() as u64 + 1;
            return capacity >= needed
                && self.accessible(at, needed * 2, true)
                && self.put_wide(at, capacity, text) < needed;
        }
        let needed = text.len() as u64 + 1;
        if capacity < needed || !self.accessible(at, needed, true) {
            return false;
        }
        let mut bytes = text.as_bytes().to_vec();
        bytes.push(0);
        self.copy_in(at, &bytes, true, false).is_ok()
    }

    /// FormatMessage(flags, source, id, language, buffer, size, arguments)
    fn format_message(&mut self, rsp: u64, a: [u64; 4], wide: bool) -> Done {
        let flags = a[0] as u32;
        let (buffer, size) = (self.stack_argument(rsp, 0), self.stack_argument(rsp, 1) & 0xFFFF_FFFF);
        let text = if flags & FROM_STRING != 0 {
            // inserts would need the arguments
            match self.text_of(a[1], -1, wide) {
                Some(t) if flags & IGNORE_INSERTS != 0 || !t.contains('%') => t,
                _ => return self.fail_format(87),
            }
        } else if flags & FROM_SYSTEM != 0 {
            match system_text(a[2] as u32) {
                Some(t) => alloc::format!("{t}\r\n"),
                None => return self.fail_format(317),
            }
        } else {
            return self.fail_format(87);
        };
        let text = if flags & MAX_WIDTH_MASK != 0 { without_breaks(&text) } else { text };
        let units = if wide { text.encode_utf16().count() } else { text.len() } as u64;
        let unit = if wide { 2 } else { 1 };
        if flags & ALLOCATE_BUFFER != 0 {
            // the pointer is stored only for a block that holds the text; `size` is the least the buffer must have
            if !self.accessible(buffer, 8, true) {
                return self.fail_format(998);
            }
            let capacity = (units + 1).max(size);
            let block = self.heap_alloc(capacity * unit);
            if block == 0 {
                return self.fail_format(8);
            }
            if !self.put_text(block, capacity, &text, wide) {
                return self.fail_format(122);
            }
            self.store_qword(buffer, block);
        } else if buffer == 0 || !self.put_text(buffer, size, &text, wide) {
            return self.fail_format(122);
        }
        self.win_error = 0;
        Done::Return(units)
    }
}

pub(super) fn call(p: &mut Process, rsp: u64, name: &str, a: [u64; 4]) -> Done {
    match name {
        "FormatMessageA" | "FormatMessageW" => p.format_message(rsp, a, name.ends_with('W')),
        _ => Done::Next,
    }
}
