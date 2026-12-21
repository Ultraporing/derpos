//! CPU faults of a Windows program as structured exceptions. The kernel does what Windows' does: it writes an
//! EXCEPTION_RECORD and a CONTEXT on the stack of the faulting thread and continues there at
//! `KiUserExceptionDispatcher` of `derpbase.dll` (userland/windows/winbase/src/seh/fault.rs), which looks for a
//! handler. The program controls its stack pointer, so nothing here trusts it: the whole frame is checked to be the
//! program's own writable memory before a byte is written, the frame starts zeroed (no kernel data in it), a fault
//! inside the dispatcher itself ends the program, and a frame that does not fit ends it as before.

use super::*;
use crate::cpu::Frame;

/// The last stack pages of the first thread are kept unmapped, so that a stack overflow has room for its frame.
const RESERVE: u64 = 16 * 1024;
const STACK_LOW: u64 = STACK_TOP - STACK_SIZE;

const RECORD: usize = 0x98;
const CONTEXT: usize = 0x4D0;
/// The frame, from the return address of the call into the dispatcher: return address, 32 bytes of shadow space,
/// the CONTEXT, the EXCEPTION_RECORD and what the fault reported (vector, error code, rip, address).
const FRAME: usize = 8 + 32 + CONTEXT + RECORD + 32;
const AT_CONTEXT: usize = 40;
const AT_RECORD: usize = AT_CONTEXT + CONTEXT;
const AT_DETAILS: usize = AT_RECORD + RECORD;

const CONTEXT_INTEGRAL: u32 = 0x10_0007; // control, integer and segment registers

const ACCESS_VIOLATION: u32 = 0xC000_0005;
const STACK_OVERFLOW: u32 = 0xC000_00FD;
const BREAKPOINT: u32 = 0x8000_0003;

/// What the exception is: code, address of the record, parameters.
struct Kind {
    code: u32,
    address: u64,
    parameters: [u64; 2],
    count: u32,
}

fn plain(code: u32, address: u64) -> Option<Kind> {
    Some(Kind { code, address, parameters: [0; 2], count: 0 })
}

impl Process {
    pub(in crate::process) fn guard_stack(&mut self) {
        self.set_present(STACK_LOW, STACK_LOW + RESERVE, false);
    }

    /// The dispatcher in derpbase.dll, and where that DLL lies; None if the program did not load it.
    fn dispatcher(&self) -> Option<(u64, core::ops::Range<u64>)> {
        let dll = self.winx.dlls.iter().find(|d| d.stem == "derpbase")?;
        let (_, entry) = dll.exports.iter().find(|(name, _)| name == "KiUserExceptionDispatcher")?;
        Some((*entry, dll.base..dll.base + dll.size))
    }

    /// An instruction that only the kernel may run: a #GP for it is a privileged instruction, else an access.
    fn privileged_at(&mut self, rip: u64) -> bool {
        if !self.accessible(rip, 2, false) {
            return false;
        }
        // SAFETY: two readable bytes, checked above
        let (first, second) = unsafe { ((rip as *const u8).read(), ((rip + 1) as *const u8).read()) };
        matches!(first, 0x6C..=0x6F | 0xE4..=0xE7 | 0xEC..=0xEF | 0xF4 | 0xFA | 0xFB)
            || first == 0x0F && matches!(second, 0x06 | 0x08 | 0x09 | 0x20..=0x23 | 0x30 | 0x32)
    }

    fn classify(&mut self, frame: &Frame, address: u64) -> Option<Kind> {
        let (rip, error) = (frame.rip, frame.error);
        match frame.vector {
            0 => plain(0xC000_0094, rip),
            1 => plain(0x8000_0004, rip),
            3 => Some(Kind { code: BREAKPOINT, address: rip.wrapping_sub(1), parameters: [0; 2], count: 1 }),
            6 => plain(0xC000_001D, rip),
            // int3 is a gate for the kernel only, so a program gets a #GP naming the vector (3 << 3 | 2); rip is the int3
            13 if error == 0x1A => Some(Kind { code: BREAKPOINT, address: rip, parameters: [0; 2], count: 1 }),
            13 if self.privileged_at(rip) => plain(0xC000_0096, rip),
            13 => Some(Kind { code: ACCESS_VIOLATION, address: rip, parameters: [0, !0], count: 2 }),
            14 => {
                // 0 read, 1 write, 8 execute
                let access = if error & 16 != 0 { 8 } else { error >> 1 & 1 };
                let overflow = (STACK_LOW - PAGE..STACK_LOW + RESERVE).contains(&address);
                let code = if overflow { STACK_OVERFLOW } else { ACCESS_VIOLATION };
                Some(Kind { code, address: rip, parameters: [access, address], count: 2 })
            }
            16 | 19 => plain(0xC000_0090, rip),
            17 => plain(0x8000_0002, rip),
            _ => None,
        }
    }

    /// Redirects the faulting thread to its exception dispatcher. False: no dispatcher, or the frame cannot be made;
    /// the caller stops the program as for any fault.
    pub(in crate::process) fn deliver_fault(&mut self, frame: &mut Frame, address: u64) -> bool {
        if self.compat_root != 0 {
            return false;
        }
        let Some((dispatcher, own_code)) = self.dispatcher() else { return false };
        // the dispatcher or what it calls failed: going on would fault again and again
        if own_code.contains(&frame.rip) {
            return false;
        }
        let Some(kind) = self.classify(frame, address) else { return false };
        let Some(base) = frame.rsp.checked_sub(FRAME as u64 - 8).map(|top| top & !15) else { return false };
        let start = base - 8;
        if kind.code == STACK_OVERFLOW {
            self.set_present(STACK_LOW, STACK_LOW + RESERVE, true);
        }
        if !self.accessible(start, FRAME as u64, true) {
            return false;
        }
        let mut bytes = [0u8; FRAME];
        fill(&mut bytes, frame, &kind, address);
        // SAFETY: the whole range is the program's writable memory (checked), `bytes` is the frame
        unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), start as *mut u8, FRAME) };
        frame.rip = dispatcher;
        frame.rsp = start;
        // the return path takes this word for the pointer to a flag after a thread switch: 0 means none
        frame.error = 0;
        frame.rflags = 0x202; // no single stepping, direction up
        frame.saved[12] = start + AT_RECORD as u64; // rcx
        frame.saved[11] = start + AT_CONTEXT as u64; // rdx
        true
    }
}

fn put(bytes: &mut [u8], at: usize, value: u64, size: usize) {
    bytes[at..at + size].copy_from_slice(&value.to_le_bytes()[..size]);
}

/// The registers of the fault in a CONTEXT (Windows' layout), the record and the details behind it.
fn fill(bytes: &mut [u8; FRAME], frame: &Frame, kind: &Kind, address: u64) {
    let context = AT_CONTEXT;
    put(bytes, context + 0x30, CONTEXT_INTEGRAL as u64, 4);
    put(bytes, context + 0x38, frame.cs, 2);
    put(bytes, context + 0x3A, frame.ss(), 2); // ds, es and gs, as Windows has them; fs is 0 here
    put(bytes, context + 0x3C, frame.ss(), 2);
    put(bytes, context + 0x40, frame.ss(), 2);
    put(bytes, context + 0x42, frame.ss(), 2);
    put(bytes, context + 0x44, frame.rflags, 4);
    // rax, rcx, rdx, rbx, rsp, rbp, rsi, rdi, r8 to r15 as the CPU pushed them
    let order = [14, 12, 11, 13, usize::MAX, 8, 10, 9, 7, 6, 5, 4, 3, 2, 1, 0];
    for (i, from) in order.into_iter().enumerate() {
        let value = if from == usize::MAX { frame.rsp } else { frame.saved[from] };
        put(bytes, context + 0x78 + i * 8, value, 8);
    }
    // an int3 leaves rip behind itself; Windows shows the instruction, in the record and in the context
    put(bytes, context + 0xF8, kind.address, 8);
    let record = AT_RECORD;
    put(bytes, record, kind.code as u64, 4);
    put(bytes, record + 0x10, kind.address, 8);
    put(bytes, record + 0x18, kind.count as u64, 4);
    for (i, value) in kind.parameters.iter().take(kind.count as usize).enumerate() {
        put(bytes, record + 0x20 + i * 8, *value, 8);
    }
    for (i, value) in [frame.vector, frame.error, frame.rip, address].into_iter().enumerate() {
        put(bytes, AT_DETAILS + i * 8, value, 8);
    }
}
