//! The `syscall` entry (LSTAR), which goes on in the common interrupt path of `entry.rs`.

use core::arch::global_asm;

// `syscall` leaves the user stack in place: switch to the thread's kernel stack
// and build the same frame an interrupt would. GS is swapped back at once, so
// nothing else has to care about it.
global_asm!(
    ".global syscall_entry",
    "syscall_entry:",
    "swapgs",
    "mov qword ptr gs:[8], rsp",
    "mov rsp, qword ptr gs:[0]",
    "push 0x2B",
    "push qword ptr gs:[8]",
    "push r11",
    "push 0x33",
    "push rcx",
    "push 0",
    "push 0x100",
    "swapgs",
    "jmp isr_common",
);
