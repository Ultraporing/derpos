//! CPU faults of a Windows program as structured exceptions. The kernel does what Windows' does: it writes an
//! EXCEPTION_RECORD and a CONTEXT on the stack of the faulting thread and continues there at
//! `KiUserExceptionDispatcher` of `derpbase.dll` (userland/windows/winbase/src/seh/fault.rs), which looks for a
//! handler. The program controls its stack pointer, so nothing here trusts it: the whole frame is checked to be the
//! program's own writable memory before a byte is written, the frame starts zeroed (no kernel data in it), and a frame that
//! does not fit ends the program as before.

use super::extended::{Extended, debug_registers};
use super::*;
use crate::cpu::Frame;

/// The last pages of every stack are kept unmapped, so that a stack overflow has room for its frame and its handlers;
/// the very last one stays unmapped, so that an overflow in the handlers cannot reach what lies below.
pub(super) const RESERVE: u64 = 28 * 1024;
const STACK_LOW: u64 = STACK_TOP - STACK_SIZE;

/// The longest instruction.
const INSTRUCTION: usize = 15;

const RECORD: usize = 0x98;
const CONTEXT: usize = 0x4D0;
/// The CONTEXT_EX behind it (three offset and length pairs) and room to 16 bytes.
const CONTEXT_EX: usize = 0x20;
/// The frame, from the return address of the call into the dispatcher: return address, 32 bytes of shadow space,
/// the CONTEXT, the EXCEPTION_RECORD and what the fault reported (vector, error code, rip, address).
const FRAME: usize = 8 + 32 + CONTEXT + CONTEXT_EX + RECORD + 32;
const AT_CONTEXT: usize = 40;
const AT_RECORD: usize = AT_CONTEXT + CONTEXT + CONTEXT_EX;
const AT_DETAILS: usize = AT_RECORD + RECORD;

/// Control, integer and segment registers, and the debug registers.
const CONTEXT_FLAGS: u32 = 0x10_0017;

const ACCESS_VIOLATION: u32 = 0xC000_0005;
const STACK_OVERFLOW: u32 = 0xC000_00FD;
const BREAKPOINT: u32 = 0x8000_0003;

/// What the exception is: code, address of the record, parameters.
pub(in crate::process) struct Kind {
    pub code: u32,
    pub address: u64,
    pub parameters: [u64; 2],
    pub count: u32,
}

/// `int 29h`, `__fastfail`: the program ends at once, no handler of its own may run.
const FAST_FAIL: u64 = 0x29 << 3 | 2;

fn plain(code: u32, address: u64) -> Option<Kind> {
    Some(Kind { code, address, parameters: [0; 2], count: 0 })
}

impl Process {
    pub(in crate::process) fn guard_stack(&mut self) {
        self.set_present(STACK_LOW, STACK_LOW + RESERVE, false);
    }

    /// The same for the stack of a new thread.
    pub(super) fn guard_thread_stack(&mut self, stack: core::ops::Range<u64>) {
        self.set_present(stack.start, stack.start + RESERVE, false);
        // stacks that lay here are gone: the list stays as short as the address space allows
        self.winx.stacks.retain(|old| old.end <= stack.start || stack.end <= old.start);
        self.winx.stacks.push(stack);
    }

    /// The low end of the stack that `rsp` is in.
    fn stack_of(&self, rsp: u64) -> Option<u64> {
        if (STACK_LOW..STACK_TOP).contains(&rsp) {
            return Some(STACK_LOW);
        }
        self.winx.stacks.iter().find(|stack| stack.contains(&rsp)).map(|stack| stack.start)
    }

    /// `_resetstkoflw`: closes the last pages of the thread's stack again, unless it still uses them.
    pub(super) fn rearm_stack(&mut self, rsp: u64) -> bool {
        let Some(low) = self.stack_of(rsp).filter(|low| rsp >= low + RESERVE) else { return false };
        self.set_present(low, low + RESERVE, false);
        true
    }

    /// The dispatcher in derpbase.dll; None if the program did not load it.
    fn dispatcher(&self) -> Option<u64> {
        let dll = self.winx.dlls.iter().find(|d| d.stem == "derpbase")?;
        dll.exports.iter().find(|(name, _)| name == "KiUserExceptionDispatcher").map(|(_, entry)| *entry)
    }

    /// Is it an instruction that only the kernel may run? `rip` is where the kernel reads it.
    fn privileged_at(&mut self, rip: u64) -> bool {
        let mut code = [0u8; INSTRUCTION];
        for (i, byte) in code.iter_mut().enumerate() {
            let Some(byte_at) = rip.checked_add(i as u64).and_then(|at| self.translate(at, false)) else { break };
            // SAFETY: a byte of a page of the program that is mapped
            *byte = unsafe { (byte_at as *const u8).read() };
        }
        is_privileged(&code)
    }

    /// `base` is what the kernel adds to an address of the program (0 for 64 bit programs).
    pub(in crate::process) fn classify(
        &mut self,
        frame: &Frame,
        address: u64,
        stack: Option<u64>,
        base: u64,
    ) -> Option<Kind> {
        let (rip, error) = (frame.rip, frame.error);
        match frame.vector {
            0 => plain(0xC000_0094, rip),
            1 => plain(0x8000_0004, rip),
            3 => Some(Kind { code: BREAKPOINT, address: rip.wrapping_sub(1), parameters: [0; 2], count: 1 }),
            // #NM: AMX without EnableProcessOptionalXStateFeatures
            6 | 7 => plain(0xC000_001D, rip),
            4 => plain(0xC000_0095, rip),
            13 if error == FAST_FAIL => None,
            13 if self.privileged_at(base + rip) => plain(0xC000_0096, rip),
            13 => Some(Kind { code: ACCESS_VIOLATION, address: rip, parameters: [0, !0], count: 2 }),
            14 => {
                // 0 read, 1 write, 8 execute
                let access = if error & 16 != 0 { 8 } else { error >> 1 & 1 };
                let overflow = stack.is_some_and(|low| (low..low + RESERVE).contains(&address));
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
        let Some(dispatcher) = self.dispatcher() else { return false };
        let stack = self.stack_of(frame.rsp);
        let Some(kind) = self.classify(frame, address, stack, 0) else { return false };
        let extended = Extended::of_thread();
        // the extended state lies above the rest, its header on a 64 byte boundary
        let Some(state_at) = frame.rsp.checked_sub(extended.length()).map(|a| a & !63) else { return false };
        let Some(base) = state_at.checked_sub(FRAME as u64 - 8).map(|top| top & !15) else { return false };
        let start = base - 8;
        if let Some(low) = stack.filter(|_| kind.code == STACK_OVERFLOW) {
            self.set_present(low + PAGE, low + RESERVE, true);
        }
        let end = state_at + extended.length();
        if !self.accessible(start, end - start, true) {
            return false;
        }
        let mut bytes = [0u8; FRAME];
        fill(&mut bytes, frame, &kind, address);
        extended.fill(&mut bytes, AT_CONTEXT, CONTEXT, state_at.wrapping_sub(start + (AT_CONTEXT + CONTEXT) as u64));
        debug_registers(&mut bytes, AT_CONTEXT + 0x48, 8);
        usercopy::write_slice(start, &bytes[..FRAME]);
        extended.write(state_at);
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
    put(bytes, context + 0x30, CONTEXT_FLAGS as u64, 4);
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

/// Does the code begin with a privileged instruction, prefixes or not? The I/O instructions belong to them, as no
/// program may use ports.
fn is_privileged(code: &[u8]) -> bool {
    let prefix = |b: &u8| matches!(b, 0x26 | 0x2E | 0x36 | 0x3E | 0x40..=0x4F | 0x64..=0x67 | 0xF0 | 0xF2 | 0xF3);
    let mut rest = code.iter().copied().skip_while(prefix);
    let mut next = || rest.next().unwrap_or(0);
    match next() {
        // ins, outs, in, out, hlt, cli, sti
        0x6C..=0x6F | 0xE4..=0xE7 | 0xEC..=0xEF | 0xF4 | 0xFA | 0xFB => true,
        0x0F => match (next(), next()) {
            (0x00, form) => matches!(form >> 3 & 7, 2 | 3), // lldt, ltr
            // lgdt, lidt, invlpg (memory only); lmsw, xsetbv, swapgs
            (0x01, form) => {
                form < 0xC0 && matches!(form >> 3 & 7, 2 | 3 | 7) || form >> 3 & 7 == 6 || matches!(form, 0xD1 | 0xF8)
            }
            // sysret, clts, invd, wbinvd, mov from and to control and debug registers, wrmsr, rdmsr, sysexit
            (0x06..=0x09 | 0x20..=0x23 | 0x30 | 0x32 | 0x35, _) => true,
            _ => false,
        },
        _ => false,
    }
}

/// For `selftest`: code that is privileged, and code that is not.
pub(super) fn selftest() -> bool {
    let yes: [&[u8]; 6] = [
        &[0xF4],
        &[0x2E, 0x66, 0xF4],
        &[0x48, 0x0F, 0x30],
        &[0x66, 0xED],
        &[0x0F, 0x01, 0x1C, 0x24],
        &[0x0F, 0x20, 0xC0],
    ];
    let no: [&[u8]; 6] =
        [&[], &[0x66; 15], &[0x48, 0x8B, 0x00], &[0x0F, 0x01, 0x04, 0x24], &[0x0F, 0xAE, 0x08], &[0x0F, 0x01, 0xF9]];
    yes.iter().all(|code| is_privileged(code)) && !no.iter().any(|code| is_privileged(code))
}
