//! The x86-64 CONTEXT record, and the functions that copy the registers into it and out again.

use core::arch::naked_asm;

/// The size of a CONTEXT in 64 bit words (0x4D0 bytes).
pub const WORDS: usize = 0x4D0 / 8;
const RSP: usize = 0x98 / 8;
const RIP: usize = 0xF8 / 8;
const FIRST_REGISTER: usize = 0x78 / 8;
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

    pub fn set_xmm(&mut self, number: u8, low: u64, high: u64) {
        let at = XMM0 + 2 * usize::from(number & 15);
        self.0[at] = low;
        self.0[at + 1] = high;
    }
}

/// The instructions that store the registers of a function's caller into the CONTEXT that `$buffer` (a register)
/// points to. `$ret` is where the return address lies relative to rsp, `$caller` the rsp the caller has after the
/// return. Only volatile registers except rcx to r9 are used, so that the arguments stay.
#[macro_export]
macro_rules! capture_context {
    ($buffer:literal, $ret:literal, $caller:literal) => {
        concat!(
            "mov dword ptr [",
            $buffer,
            " + 0x30], 0x10000F\n",
            "stmxcsr dword ptr [",
            $buffer,
            " + 0x34]\n",
            "mov word ptr [",
            $buffer,
            " + 0x38], cs\n",
            "mov word ptr [",
            $buffer,
            " + 0x3A], ds\n",
            "mov word ptr [",
            $buffer,
            " + 0x3C], es\n",
            "mov word ptr [",
            $buffer,
            " + 0x3E], fs\n",
            "mov word ptr [",
            $buffer,
            " + 0x40], gs\n",
            "mov word ptr [",
            $buffer,
            " + 0x42], ss\n",
            "mov [",
            $buffer,
            " + 0x80], rcx\n",
            "mov [",
            $buffer,
            " + 0x88], rdx\n",
            "mov [",
            $buffer,
            " + 0x90], rbx\n",
            "mov [",
            $buffer,
            " + 0xA0], rbp\n",
            "mov [",
            $buffer,
            " + 0xA8], rsi\n",
            "mov [",
            $buffer,
            " + 0xB0], rdi\n",
            "mov [",
            $buffer,
            " + 0xB8], r8\n",
            "mov [",
            $buffer,
            " + 0xC0], r9\n",
            "mov [",
            $buffer,
            " + 0xC8], r10\n",
            "mov [",
            $buffer,
            " + 0xD0], r11\n",
            "mov [",
            $buffer,
            " + 0xD8], r12\n",
            "mov [",
            $buffer,
            " + 0xE0], r13\n",
            "mov [",
            $buffer,
            " + 0xE8], r14\n",
            "mov [",
            $buffer,
            " + 0xF0], r15\n",
            "lea r10, [rsp + ",
            $caller,
            "]\n",
            "mov [",
            $buffer,
            " + 0x98], r10\n",
            "mov r10, [rsp + ",
            $ret,
            "]\n",
            "mov [",
            $buffer,
            " + 0xF8], r10\n",
            "pushfq\n",
            "pop r10\n",
            "mov dword ptr [",
            $buffer,
            " + 0x44], r10d\n",
            "movups [",
            $buffer,
            " + 0x1A0], xmm0\n",
            "movups [",
            $buffer,
            " + 0x1B0], xmm1\n",
            "movups [",
            $buffer,
            " + 0x1C0], xmm2\n",
            "movups [",
            $buffer,
            " + 0x1D0], xmm3\n",
            "movups [",
            $buffer,
            " + 0x1E0], xmm4\n",
            "movups [",
            $buffer,
            " + 0x1F0], xmm5\n",
            "movups [",
            $buffer,
            " + 0x200], xmm6\n",
            "movups [",
            $buffer,
            " + 0x210], xmm7\n",
            "movups [",
            $buffer,
            " + 0x220], xmm8\n",
            "movups [",
            $buffer,
            " + 0x230], xmm9\n",
            "movups [",
            $buffer,
            " + 0x240], xmm10\n",
            "movups [",
            $buffer,
            " + 0x250], xmm11\n",
            "movups [",
            $buffer,
            " + 0x260], xmm12\n",
            "movups [",
            $buffer,
            " + 0x270], xmm13\n",
            "movups [",
            $buffer,
            " + 0x280], xmm14\n",
            "movups [",
            $buffer,
            " + 0x290], xmm15\n",
        )
    };
}

/// RtlCaptureContext(context): the registers of the caller, which continues at the return address.
#[unsafe(no_mangle)]
#[unsafe(naked)]
pub unsafe extern "system" fn RtlCaptureContext(_context: *mut Context) {
    naked_asm!("mov rax, rcx", capture_context!("rax", "0", "8"), "ret")
}

/// RtlRestoreContext(context, record): continues with the registers of the context; does not return. The floating
/// point registers are only loaded if the context says it has them. rflags goes through `popfq`, which in user mode
/// only changes the flags a program may change; the stack is the context's, with the return address below its rsp.
#[unsafe(no_mangle)]
#[unsafe(naked)]
pub unsafe extern "system" fn RtlRestoreContext(_context: *const Context, _record: *const u8) {
    naked_asm!(
        "test dword ptr [rcx + 0x30], 8",
        "jz 2f",
        "movups xmm0, [rcx + 0x1A0]",
        "movups xmm1, [rcx + 0x1B0]",
        "movups xmm2, [rcx + 0x1C0]",
        "movups xmm3, [rcx + 0x1D0]",
        "movups xmm4, [rcx + 0x1E0]",
        "movups xmm5, [rcx + 0x1F0]",
        "movups xmm6, [rcx + 0x200]",
        "movups xmm7, [rcx + 0x210]",
        "movups xmm8, [rcx + 0x220]",
        "movups xmm9, [rcx + 0x230]",
        "movups xmm10, [rcx + 0x240]",
        "movups xmm11, [rcx + 0x250]",
        "movups xmm12, [rcx + 0x260]",
        "movups xmm13, [rcx + 0x270]",
        "movups xmm14, [rcx + 0x280]",
        "movups xmm15, [rcx + 0x290]",
        "2:",
        "mov rbx, [rcx + 0x90]",
        "mov rbp, [rcx + 0xA0]",
        "mov rsi, [rcx + 0xA8]",
        "mov rdi, [rcx + 0xB0]",
        "mov r8, [rcx + 0xB8]",
        "mov r9, [rcx + 0xC0]",
        "mov r10, [rcx + 0xC8]",
        "mov r11, [rcx + 0xD0]",
        "mov r12, [rcx + 0xD8]",
        "mov r13, [rcx + 0xE0]",
        "mov r14, [rcx + 0xE8]",
        "mov r15, [rcx + 0xF0]",
        "mov rax, [rcx + 0x98]",
        "sub rax, 16",
        "mov rdx, [rcx + 0xF8]",
        "mov [rax + 8], rdx",
        "mov edx, [rcx + 0x44]",
        "or edx, 2",
        "mov [rax], rdx",
        "mov rsp, rax",
        "mov rax, [rcx + 0x78]",
        "mov rdx, [rcx + 0x88]",
        "mov rcx, [rcx + 0x80]",
        "popfq",
        "ret",
    )
}
