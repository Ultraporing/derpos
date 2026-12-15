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

const MMAP: u64 = 9;
const FORK: u64 = 57;
const WAIT4: u64 = 61;
const MIB: u64 = 1 << 20;

/// Memory: what ended children used comes back, and a program that takes all it gets leaves the system its own share.
pub fn memory() {
    let mut fine = 0;
    for _ in 0..100 {
        let pid = syscall(FORK, 0, 0, 0, 0, 0, 0);
        if pid == 0 {
            // private, anonymous
            let area = syscall(MMAP, 0, 8 * MIB, 3, 0x22, u64::MAX, 0);
            exit(if area > 0 { 0 } else { 1 })
        }
        let mut status = 1u32;
        syscall(WAIT4, pid as u64, &mut status as *mut u32 as u64, 0, 0, 0, 0);
        fine += u32::from(status == 0);
    }
    print(if fine == 100 { "a hundred children, memory came back\n" } else { "MEMORY LOST\n" });
    // at fixed addresses, one piece after the other, until refused
    let mut at = 0x10_0000_0000u64 * 8;
    let mut taken = 0;
    while taken < 4096 && syscall(MMAP, at, 4 * MIB, 3, 0x32, u64::MAX, 0) == at as i64 {
        at += 4 * MIB;
        taken += 1;
    }
    // the kernel still has room for its own work
    for _ in 0..16 {
        open(b"demo.elf\0".as_ptr(), 0);
    }
    print(if taken < 4096 { "all memory asked for: refused in time\n" } else { "NEVER REFUSED\n" });
}
