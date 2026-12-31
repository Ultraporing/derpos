//! The 32 bit CONTEXT: how it is taken from the caller of a function and how the program goes on with one.

use core::arch::naked_asm;

/// CONTEXT, as 32 bit words; `extended` (the `fxsave` area) lies at 0xCC.
#[repr(C, align(4))]
pub struct Context(pub [u32; 179]);

impl Context {
    pub fn eip(&self) -> u32 {
        self.0[0xB8 / 4]
    }
}

/// The body of an entry point that needs the registers of its caller: builds a CONTEXT on the stack, as the caller
/// will see them after the call (its `$bytes` of arguments removed, as stdcall does), and calls `$target` (cdecl) with
/// the arguments, given as their offsets from the context from the last to the first, and the context after them.
macro_rules! capture {
    ($bytes:literal, $target:path, $($push:literal),+) => {
        core::arch::naked_asm!(
            "pushfd",
            "sub esp, 0x2CC",
            "mov [esp + 0xB0], eax",
            "mov [esp + 0xAC], ecx",
            "mov [esp + 0xA8], edx",
            "mov [esp + 0xA4], ebx",
            "mov [esp + 0xB4], ebp",
            "mov [esp + 0xA0], esi",
            "mov [esp + 0x9C], edi",
            "mov eax, [esp + 0x2CC]",
            "mov [esp + 0xC0], eax",
            "mov eax, [esp + 0x2D0]",
            "mov [esp + 0xB8], eax",
            concat!("lea eax, [esp + 0x2D4 + ", $bytes, "]"),
            "mov [esp + 0xC4], eax",
            "mov eax, cs",
            "mov [esp + 0xBC], eax",
            "mov eax, ss",
            "mov [esp + 0xC8], eax",
            "mov eax, ds",
            "mov [esp + 0x98], eax",
            "mov eax, es",
            "mov [esp + 0x94], eax",
            "mov eax, fs",
            "mov [esp + 0x90], eax",
            "mov eax, gs",
            "mov [esp + 0x8C], eax",
            "mov dword ptr [esp], 0x10007", // control, integer and segment registers
            "cld",
            "mov eax, esp",
            "push eax",
            $(concat!("push dword ptr [eax + ", $push, "]"),)+
            "call {target}",
            "int3",
            target = sym $target,
        )
    };
}
pub(crate) use capture;

/// Goes on with the registers of `context`; does not return. The floating point state is only loaded if the context
/// says it has it. The stack is the context's: flags, ecx and eip are put below its stack pointer and taken from there.
#[unsafe(naked)]
pub unsafe extern "C" fn resume(_context: *mut Context) -> ! {
    naked_asm!(
        "mov ecx, [esp + 4]",
        // debug registers and extended state come from behind the CONTEXT
        "test dword ptr [ecx], 0x50",
        "jz 3f",
        "push ecx",
        "call {extra}", // stdcall: it takes its argument off
        "mov ecx, [esp + 4]",
        "3:",
        "test dword ptr [ecx], 0x20",
        "jz 2f",
        "lea eax, [ecx + 0xCC]",
        "test eax, 15",
        "jnz 2f",
        "fxrstor [eax]",
        "2:",
        // RF (go on past an execution breakpoint) only `iretd` can set
        "test dword ptr [ecx + 0xC0], 0x10000",
        "jnz 4f",
        "mov edx, [ecx + 0xC4]",
        "sub edx, 12",
        "mov eax, [ecx + 0xC0]",
        "mov [edx], eax",
        "mov eax, [ecx + 0xAC]",
        "mov [edx + 4], eax",
        "mov eax, [ecx + 0xB8]",
        "mov [edx + 8], eax",
        "mov [ecx + 0xC4], edx",
        "lea esp, [ecx + 0x9C]",
        "pop edi",
        "pop esi",
        "pop ebx",
        "pop edx",
        "pop ecx",
        "pop eax",
        "pop ebp",
        "mov esp, [esp + 0x0C]", // the context's stack pointer
        "popfd",
        "pop ecx",
        "ret",
        "4:",
        "mov edx, [ecx + 0xC4]",
        "sub edx, 16",
        "mov eax, [ecx + 0xAC]",
        "mov [edx], eax",
        "mov eax, [ecx + 0xB8]",
        "mov [edx + 4], eax",
        "mov eax, cs",
        "mov [edx + 8], eax",
        "mov eax, [ecx + 0xC0]",
        "mov [edx + 12], eax",
        "mov [ecx + 0xC4], edx",
        "lea esp, [ecx + 0x9C]",
        "pop edi",
        "pop esi",
        "pop ebx",
        "pop edx",
        "pop ecx",
        "pop eax",
        "pop ebp",
        "mov esp, [esp + 0x0C]",
        "pop ecx",
        "iretd",
        extra = sym crate::xstate::restore_extra,
    )
}
