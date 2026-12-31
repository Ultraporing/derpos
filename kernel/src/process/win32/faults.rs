//! CPU faults of a 32 bit program as structured exceptions, as `winapi/faults.rs` does it for 64 bit programs: an
//! EXCEPTION_RECORD and a CONTEXT go on the stack of the faulting thread, which continues at
//! `KiUserExceptionDispatcher` of derpbase32.dll (userland/windows/winbase/src/seh32). The program controls its stack
//! pointer: the whole frame is checked to be its own writable memory before a byte is written, it starts zeroed, and a
//! frame that does not fit ends the program.

use super::*;
use crate::cpu::{Frame, USER32_CODE};
use crate::process::winapi::extended::{Extended, debug_registers};
use crate::process::winapi::faults::Kind;

/// The sizes of the CONTEXT and of the record.
const CONTEXT: usize = 0x2CC;
/// The CONTEXT_EX behind it, which lies at the frame's end.
const CONTEXT_EX: u64 = 0x20;
const RECORD: usize = 0x50;
/// The frame, from the stack pointer the dispatcher starts with: a return address (none) and two arguments, the
/// record, what the fault reported (vector, error code, eip, address; 64 bit each) and the CONTEXT.
const AT_RECORD: usize = 16;
const AT_DETAILS: usize = AT_RECORD + RECORD;
/// The area the dispatcher saves the floating point state to (CONTEXT + 0xCC) must be aligned to 16 bytes.
const AT_CONTEXT: usize = (AT_DETAILS + 32).next_multiple_of(16) + 4;
const FRAME_SIZE: usize = AT_CONTEXT + CONTEXT;
/// Left free above the frame: going on with the context writes a little below the stack pointer it holds.
const GAP: u64 = 64;

impl Process {
    /// Redirects the faulting thread to its exception dispatcher. False: the frame cannot be made (or it is not the
    /// program's 32 bit code that faulted); the caller stops the program as for any fault.
    pub(in crate::process) fn deliver_fault32(&mut self, frame: &mut Frame, address: u64) -> bool {
        let Some(dispatcher) = self.win32.as_ref().map(|w| w.dispatcher) else { return false };
        if frame.cs != USER32_CODE {
            return false;
        }
        // stack overflows are not told apart: there is no room kept for their handlers
        let Some(kind) = self.classify(frame, address, None, BASE) else { return false };
        let esp = frame.rsp & 0xFFFF_FFFF;
        let extended = Extended::of_thread();
        // the extended state lies above the rest, its header on a 64 byte boundary
        let Some(state_at) = esp.checked_sub(GAP + extended.length()).map(|a| a & !63) else { return false };
        let Some(below) = state_at.checked_sub(FRAME_SIZE as u64 + CONTEXT_EX) else { return false };
        // the CONTEXT at 4 past a multiple of 16
        let start = below & !15;
        let end = state_at + extended.length();
        if !self.accessible(BASE + start, end - start, true) {
            return false;
        }
        let mut bytes = [0u8; FRAME_SIZE + CONTEXT_EX as usize];
        fill(&mut bytes[..FRAME_SIZE], frame, &kind, address, start);
        let distance = state_at.wrapping_sub(start + FRAME_SIZE as u64);
        extended.fill(&mut bytes, AT_CONTEXT, CONTEXT, distance);
        debug_registers(&mut bytes, AT_CONTEXT + 4, 4);
        let length = bytes.len().min((end - start) as usize);
        usercopy::write_slice(BASE + start, &bytes[..length]);
        extended.write(BASE + state_at);
        frame.rip = dispatcher as u64;
        frame.rsp = start;
        // the return path takes this word for the pointer to a flag after a thread switch: 0 means none
        frame.error = 0;
        frame.rflags = 0x202; // no single stepping, direction up
        true
    }
}

fn put(bytes: &mut [u8], at: usize, value: u64, size: usize) {
    bytes[at..at + size].copy_from_slice(&value.to_le_bytes()[..size]);
}

/// The registers of the fault in a 32 bit CONTEXT, the record and the details behind it; `start` is where the frame
/// will lie.
fn fill(bytes: &mut [u8], frame: &Frame, kind: &Kind, address: u64, start: u64) {
    put(bytes, 4, start + AT_RECORD as u64, 4);
    put(bytes, 8, start + AT_CONTEXT as u64, 4);
    let context = AT_CONTEXT;
    put(bytes, context, 0x1_0017, 4); // control, integer, segment and debug registers
    for (at, value) in [(0x94, frame.ss()), (0x98, frame.ss()), (0xC8, frame.ss()), (0xBC, frame.cs)] {
        put(bytes, context + at, value, 4);
    }
    // edi, esi, ebx, edx, ecx, eax, ebp, as the CPU pushed them
    for (i, from) in [9, 10, 13, 11, 12, 14, 8].into_iter().enumerate() {
        put(bytes, context + 0x9C + i * 4, frame.saved[from], 4);
    }
    // an int3 leaves eip behind itself; Windows shows the instruction, in the record and in the context
    put(bytes, context + 0xB8, kind.address, 4);
    put(bytes, context + 0xC0, frame.rflags, 4);
    put(bytes, context + 0xC4, frame.rsp, 4);
    put(bytes, AT_RECORD, kind.code as u64, 4);
    put(bytes, AT_RECORD + 0x0C, kind.address, 4);
    put(bytes, AT_RECORD + 0x10, kind.count as u64, 4);
    for (i, value) in kind.parameters.iter().take(kind.count as usize).enumerate() {
        put(bytes, AT_RECORD + 0x14 + i * 4, *value, 4);
    }
    for (i, value) in [frame.vector, frame.error, frame.rip, address].into_iter().enumerate() {
        put(bytes, AT_DETAILS + i * 8, value, 8);
    }
}
