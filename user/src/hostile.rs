//! Arguments made to break the kernel: each must give an error or end the program, never halt the machine.

use super::*;

const RT_SIGACTION: u64 = 13;
const CLONE: u64 = 56;
const KILL: u64 = 62;
const GETDENTS64: u64 = 217;

pub fn calls() {
    // a thread whose thread local storage is no address: the kernel would load it into a CPU register
    let mut stack = [0u64; 512];
    let top = stack.as_mut_ptr() as u64 + 4096;
    let flags = 0x100 | 0x10000 | 0x80000; // VM, THREAD, SETTLS
    let result = syscall(CLONE, flags, top, 0, 0, 0x8000_0000_0000_0000, 0);
    print(if result == -22 { "bad thread storage refused\n" } else { "NOT REFUSED\n" });
    // a directory read from the middle of an entry
    let directory = open(b".\0".as_ptr(), 0x10000);
    syscall(LSEEK, directory as u64, 1, 0, 0, 0, 0);
    let mut entries = [0u8; 512];
    let result = syscall(GETDENTS64, directory as u64, entries.as_mut_ptr() as u64, 512, 0, 0, 0);
    print(if result < 0 { "bad directory position refused\n" } else { "NOT REFUSED\n" });
}

/// A signal for a program whose stack pointer leaves no room for its frame: the program ends.
pub fn bad_stack() -> ! {
    extern "C" fn handler(_: i32) {}
    let action: [u64; 4] = [handler as *const () as u64, 0x0400_0000, handler as *const () as u64, 0];
    syscall(RT_SIGACTION, 10, action.as_ptr() as u64, 0, 8, 0, 0);
    let pid = syscall(GETPID, 0, 0, 0, 0, 0, 0);
    print("signal without a stack\n");
    unsafe {
        asm!("mov rsp, 0x100", "syscall", "ud2", in("rax") KILL, in("rdi") pid, in("rsi") 10u64, options(noreturn))
    }
}
