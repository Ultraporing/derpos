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

/// `process_vm_readv` of four bytes, and 200 sleeps of a millisecond that last that long.
unsafe fn others() {
    unsafe {
        let pid = fork();
        if pid == 0 {
            let wait = [2u32, 0];
            syscall(162, &raw const wait, 0usize);
            _exit(0)
        }
        let mut got = 0u32;
        let local = [(&raw mut got) as u32, 4];
        let remote = [(&raw const VALUE) as u32, 4];
        let read = syscall(347, pid, local.as_ptr(), 1, remote.as_ptr(), 1, 0) == 4 && got == 0x1111_2222;
        kill(pid, 9);
        let mut status = 0;
        waitpid(pid, &mut status, 0);
        printf(c"libc: ptrace process_vm %s\n".as_ptr(), word(read));
        let (mut before, mut after) = ([0u32; 2], [0u32; 2]);
        let millisecond = [0u32, 1_000_000];
        syscall(265, 1, &raw mut before);
        for _ in 0..200 {
            syscall(162, &raw const millisecond, 0usize);
        }
        syscall(265, 1, &raw mut after);
        let took = |t: [u32; 2]| u64::from(t[0]) * 1000 + u64::from(t[1]) / 1_000_000;
        let slept = (195..1500).contains(&(took(after) - took(before)));
        printf(c"libc: ptrace short sleep %s\n".as_ptr(), word(slept));
    }
}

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
        others();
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
