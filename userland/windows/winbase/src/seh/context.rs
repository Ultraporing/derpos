//! The x86-64 CONTEXT record, and the functions that copy the registers into it and out again.

use core::arch::naked_asm;

/// The size of a CONTEXT in 64 bit words (0x4D0 bytes).
pub const WORDS: usize = 0x4D0 / 8;
/// rflags are the upper half of this word.
const FLAGS: usize = 0x40 / 8;
const RSP: usize = 0x98 / 8;
const RIP: usize = 0xF8 / 8;
const FIRST_REGISTER: usize = 0x78 / 8;
/// The FXSAVE area: control word, status word, ...
const X87: usize = 0x100 / 8;
const XMM0: usize = 0x1A0 / 8;

/// A CONTEXT as an array of words: the layout is Windows' (winnt.h), which programs read and write by offset.
#[repr(C, align(16))]
#[derive(Clone, Copy)]
pub struct Context(pub [u64; WORDS]);

impl Context {
    /// A general register by its number in the instruction encoding: rax, rcx, rdx, rbx, rsp, rbp, rsi, rdi, r8 to r15.
    pub fn register(&self, number: u8) -> u64 {
        self.0[FIRST_REGISTER + usize::from(number & 15)]
    }

    pub fn set_register(&mut self, number: u8, value: u64) {
        self.0[FIRST_REGISTER + usize::from(number & 15)] = value;
    }

    pub fn rsp(&self) -> u64 {
        self.0[RSP]
    }

    pub fn rip(&self) -> u64 {
        self.0[RIP]
    }

    pub fn set_rsp(&mut self, value: u64) {
        self.0[RSP] = value;
    }

    pub fn set_rip(&mut self, value: u64) {
        self.0[RIP] = value;
    }

    /// Makes the registers of a fault fit to go on elsewhere: no x87 exception that would be reported again, string
    /// instructions go upwards, no single step.
    pub fn settle(&mut self) {
        self.0[FLAGS] &= !(0x500 << 32);
        self.0[X87] &= !(0x80FF << 16);
    }

    pub fn set_xmm(&mut self, number: u8, low: u64, high: u64) {
        let at = XMM0 + 2 * usize::from(number & 15);
        self.0[at] = low;
        self.0[at + 1] = high;
    }
}

/// The instructions that store the registers of a function's caller into the CONTEXT that rax points to. `$ret` is
/// where the return address lies relative to rsp, `$caller` the rsp the caller has after the return. Only volatile
/// registers except rcx to r9 are used, so that the arguments stay.
#[macro_export]
macro_rules! capture_context {
    ($ret:literal, $caller:literal) => {
        concat!(
            "mov dword ptr [rax + 0x30], 0x10000F\n",
            "stmxcsr dword ptr [rax + 0x34]\n",
            "mov word ptr [rax + 0x38], cs\n",
            "mov word ptr [rax + 0x3A], ds\n",
            "mov word ptr [rax + 0x3C], es\n",
            "mov word ptr [rax + 0x3E], fs\n",
            "mov word ptr [rax + 0x40], gs\n",
            "mov word ptr [rax + 0x42], ss\n",
            "mov [rax + 0x80], rcx\n",
            "mov [rax + 0x88], rdx\n",
            "mov [rax + 0x90], rbx\n",
            "mov [rax + 0xA0], rbp\n",
            "mov [rax + 0xA8], rsi\n",
            "mov [rax + 0xB0], rdi\n",
            "mov [rax + 0xB8], r8\n",
            "mov [rax + 0xC0], r9\n",
            "mov [rax + 0xC8], r10\n",
            "mov [rax + 0xD0], r11\n",
            "mov [rax + 0xD8], r12\n",
            "mov [rax + 0xE0], r13\n",
            "mov [rax + 0xE8], r14\n",
            "mov [rax + 0xF0], r15\n",
            "lea r10, [rsp + ",
            $caller,
            "]\n",
            "mov [rax + 0x98], r10\n",
            "mov r10, [rsp + ",
            $ret,
            "]\n",
            "mov [rax + 0xF8], r10\n",
            "pushfq\n",
            "pop r10\n",
            "mov dword ptr [rax + 0x44], r10d\n",
            "fxsave64 [rax + 0x100]\n",
        )
    };
}

/// RtlCaptureContext(context): the registers of the caller, which continues at the return address.
#[unsafe(no_mangle)]
#[unsafe(naked)]
pub unsafe extern "system" fn RtlCaptureContext(_context: *mut Context) {
    naked_asm!("mov rax, rcx", capture_context!("0", "8"), "ret")
}
