//! What a tracer must not reach: the kernel, programs it does not trace, registers that would break out.

use super::*;

const KERNEL: [u64; 4] = [0xFFFF_8000_0000_0000, 0xFFFF_FF00_0010_0000, 0x0000_8000_0000_0000, u64::MAX - 7];

pub fn run() {
    let own = unsafe { getpid() };
    say("attach to itself refused", ptrace(ATTACH, own, 0, 0) == -1);
    say("attach to nobody refused", ptrace(ATTACH, 999_999, 0, 0) == -3 && ptrace(SEIZE, -5, 0, 0) == -3);
    say("requests without a tracee refused", ptrace(CONT, 1, 0, 0) == -3 && peek(own, 0) == Err(-3));
    let child = tracee(|| 0);
    let memory = KERNEL.iter().all(|&at| peek(child, at) == Err(-5) && ptrace(POKEDATA, child, at, 0) == -5);
    say("kernel memory refused", memory && peek(child, 0) == Err(-5) && ptrace(POKEDATA, child, 8, 1) == -5);
    let debug = KERNEL.iter().all(|&at| ptrace(POKEUSER, child, 848, at) < 0);
    say("kernel debug addresses refused", debug);
    let good = registers(child);
    let mut bad = good;
    bad.fs_base = KERNEL[0];
    say("kernel segment base refused", set_registers(child, &bad) == -5);
    // flags a program may not have, selectors of the kernel
    let mut wild = good;
    (wild.eflags, wild.cs, wild.ss) = (wild.eflags | 0x3000 | 0x4000, 0x33, 0x2B);
    set_registers(child, &wild);
    let now = registers(child);
    say("privileged flags dropped", now.eflags & 0x3000 == 0 && now.cs == 0x33 && now.eflags & 0x200 != 0);
    // an instruction pointer into the kernel faults in the program
    let mut jump = good;
    (jump.rip, jump.orig_rax) = (KERNEL[0], u64::MAX);
    let refused = set_registers(child, &jump);
    ptrace(CONT, child, 0, 0);
    let (_, status) = wait(child);
    say("jump into the kernel faults", refused < 0 || stopped(status) == 11);
    ptrace(KILL, child, 0, 0);
    wait(child);
    // without waiting: nobody is left, traced or not
    let mut status = 0;
    // SAFETY: a status word of our own
    let who = unsafe { syscall(61, -1 as std::ffi::c_long, &mut status as *mut std::ffi::c_int, ALL | 1, 0usize) };
    say("nothing to wait for afterwards", who == -1);
}
