//! `ptrace` of a 32 bit program: its registers, system call stops, memory and single steps, on a forked child.

use super::*;

const PTRACE: c_int = 26;
const TRACEME: c_int = 0;
const PEEKDATA: c_int = 2;
const POKEDATA: c_int = 5;
const CONT: c_int = 7;
const SINGLESTEP: c_int = 9;
const GETREGS: c_int = 12;
const SETREGS: c_int = 13;
const SYSCALL: c_int = 24;
const SIGTRAP: c_int = 5;
const SIGSTOP: c_int = 19;
const EIO: c_int = 5;

static mut VALUE: u32 = 0x1111_2222;

/// `user_regs_struct` of i386.
#[repr(C)]
#[derive(Default)]
struct Regs {
    ebx: u32,
    ecx: u32,
    edx: u32,
    other: [u32; 3],
    eax: u32,
    segments: [u32; 4],
    orig_eax: u32,
    eip: u32,
    cs: u32,
    eflags: u32,
    esp: u32,
    ss: u32,
}

unsafe fn ptrace(request: c_int, pid: c_int, address: usize, data: usize) -> c_int {
    unsafe { syscall(PTRACE, request, pid, address, data) }
}

unsafe fn registers(pid: c_int) -> Regs {
    let mut regs = Regs::default();
    unsafe { ptrace(GETREGS, pid, 0, (&raw mut regs) as usize) };
    regs
}

/// The signal of the next stop, 0 if the child is not stopped.
unsafe fn stop(pid: c_int) -> c_int {
    let mut status = 0;
    let who = unsafe { waitpid(pid, &mut status, 0) };
    if who == pid && status & 0xFF == 0x7F { status >> 8 & 0xFF } else { 0 }
}

unsafe fn child() -> ! {
    unsafe {
        ptrace(TRACEME, 0, 0, 0);
        raise(SIGSTOP);
        let written = syscall(4, 1000, &raw const VALUE, 4);
        let changed = (&raw const VALUE).read_volatile() == 0x5555;
        _exit(if changed && written == -1 { 7 } else { 1 })
    }
}

pub unsafe fn run() {
    unsafe {
        let pid = fork();
        if pid == 0 {
            child();
        }
        let started = stop(pid) == SIGSTOP;
        // past what is left of `raise` to the entry of the write
        let mut entry = Regs::default();
        for _ in 0..16 {
            ptrace(SYSCALL, pid, 0, 0);
            stop(pid);
            entry = registers(pid);
            if entry.orig_eax == 4 {
                break;
            }
        }
        let arguments = entry.ebx == 1000 && entry.edx == 4 && entry.eax as i32 == -38;
        let segments = entry.cs == 0x23 && entry.ss == 0x2B;
        printf(c"libc: ptrace syscall entry %s\n".as_ptr(), word(started && arguments && segments));
        let mut value = 0u32;
        let at = (&raw const VALUE) as usize;
        let read = ptrace(PEEKDATA, pid, at, (&raw mut value) as usize) == 0 && value == 0x1111_2222;
        let wrote = ptrace(POKEDATA, pid, at, 0x5555) == 0;
        let kernel = refused(ptrace(PEEKDATA, pid, 0xFFFF_F000, (&raw mut value) as usize), EIO);
        printf(c"libc: ptrace memory %s\n".as_ptr(), word(read && wrote && kernel));
        ptrace(SYSCALL, pid, 0, 0);
        let stopped = stop(pid) == SIGTRAP;
        let mut exit = registers(pid);
        printf(c"libc: ptrace syscall exit %s\n".as_ptr(), word(stopped && exit.eax as i32 == -9));
        let before = exit.eip;
        exit.cs = 0x23;
        let set = ptrace(SETREGS, pid, 0, (&raw const exit) as usize) == 0;
        ptrace(SINGLESTEP, pid, 0, 0);
        let stepped = stop(pid) == SIGTRAP && registers(pid).eip != before;
        printf(c"libc: ptrace single step %s\n".as_ptr(), word(set && stepped));
        ptrace(CONT, pid, 0, 0);
        let mut status = 0;
        let ended = waitpid(pid, &mut status, 0) == pid && status == 7 << 8;
        printf(c"libc: ptrace end %s\n".as_ptr(), word(ended));
    }
}
