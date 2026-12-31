//! Signals, waitid and fork/exec from threads of the 32 bit test program, also with frames that ask for privileges.

use super::*;
use core::arch::asm;
use core::ptr::{null, null_mut};

const SIGKILL: c_int = 9;
const SIGUSR1: c_int = 10;
const SIGUSR2: c_int = 12;
const SA_SIGINFO: i32 = 4;
const SA_ONSTACK: i32 = 0x0800_0000;
const EINVAL: c_int = 22;
const EFAULT: c_int = 14;
const ESRCH: c_int = 3;
const ECHILD: c_int = 10;

/// musl's `struct sigaction` of i386.
#[repr(C)]
pub struct Action {
    handler: usize,
    mask: [u32; 32],
    flags: i32,
    restorer: usize,
}

impl Action {
    pub fn new(handler: usize, flags: i32) -> Action {
        Action { handler, mask: [0; 32], flags, restorer: 0 }
    }
}

static mut HITS: u32 = 0;
static mut SEEN_TID: c_int = 0;
static mut SEEN_CODE: i32 = 0;
static mut SEEN_STACK: usize = 0;
static mut SEEN_FSAVE: bool = false;
static mut SEEN_VECTOR: u32 = 1;
static mut HOSTILE: bool = false;
static mut STACK: [u8; 16384] = [0; 16384];

unsafe fn gettid() -> c_int {
    unsafe { syscall(224) }
}

/// The handler with siginfo; with `HOSTILE` it also rewrites the saved context.
extern "C" fn informed(signal: c_int, info: *const i32, context: *mut u32) {
    unsafe {
        let local = 0u32;
        SEEN_STACK = core::hint::black_box(&local) as *const u32 as usize;
        HITS += (signal == SIGUSR1 && *info == SIGUSR1) as u32;
        SEEN_CODE = *info.add(2);
        SEEN_TID = gettid();
        // the FSAVE header of `fpstate`: control word as in the FXSAVE image behind it, and the magic 0
        let state = *context.add(5 + 19) as *const u8;
        let magic = state.add(110).cast::<u16>().read();
        let control = state.cast::<u16>().read();
        SEEN_FSAVE = magic == 0 && control == state.add(112).cast::<u16>().read() && control & 0x300 != 0;
        if HOSTILE {
            let registers = context.add(5);
            // FS: a kernel selector; ES, DS, CS, SS: nonsense; flags: IOPL 3, trap, alignment, VM, no interrupts
            *registers.add(1) = 0x08;
            *registers.add(2) = 0x1234;
            *registers.add(3) = 0x1234;
            *registers.add(11) = 1234; // eax
            *registers.add(15) = 0x08;
            *registers.add(16) = (*registers.add(16) | 0x3000 | 0x100 | 0x2_0000) & !0x200;
            *registers.add(18) = 0x10;
            // every bit of MXCSR, also the reserved ones
            let fpu = *registers.add(19) as *mut u32;
            *fpu.add((112 + 24) / 4) = u32::MAX;
        }
    }
}

/// The plain handler: clobbers a vector register.
extern "C" fn plain(signal: c_int) {
    unsafe {
        HITS += (signal == SIGUSR2) as u32;
        let seen: u32;
        // the registers of a handler are the initial ones
        asm!("movd {0}, xmm5", "pcmpeqd xmm5, xmm5", out(reg) seen, out("xmm5") _);
        SEEN_VECTOR = seen;
    }
}

unsafe fn catch(signal: c_int, handler: usize, flags: i32) -> bool {
    let action = Action { handler, mask: [0; 32], flags, restorer: 0 };
    unsafe { sigaction(signal, &action, null_mut()) == 0 }
}

/// `int 0x80` by hand, so that registers can be looked at around it.
unsafe fn kill_self(signal: c_int, edi: u32, vector: u32) -> (i32, u32, u32) {
    let result: i32;
    let (kept_edi, kept_vector): (u32, u32);
    unsafe {
        let pid = getpid();
        asm!(
            "movd xmm5, {vector}",
            "int 0x80",
            "movd {vector}, xmm5",
            vector = inout(reg) vector => kept_vector,
            inout("eax") 37 => result,
            in("ebx") pid,
            in("ecx") signal,
            inout("edi") edi => kept_edi,
            out("xmm5") _,
        );
    }
    (result, kept_edi, kept_vector)
}

/// Frames: both forms, registers kept, the mask, the signal stack and a context that asks for privileges.
unsafe fn frames() -> u32 {
    unsafe {
        let mut bad = !catch(SIGUSR1, informed as *const () as usize, SA_SIGINFO) as u32;
        bad += !catch(SIGUSR2, plain as *const () as usize, 0) as u32;
        bad += (raise(SIGUSR1) != 0 || HITS != 1 || SEEN_CODE != -6 || SEEN_TID != gettid()) as u32;
        bad += (kill_self(SIGUSR2, 0x1122_3344, 0x5566_7788) != (0, 0x1122_3344, 0x5566_7788) || HITS != 2) as u32;
        printf(c"libc: frames %s\n".as_ptr(), word(bad == 0));
        printf(c"libc: handler registers %s\n".as_ptr(), word(SEEN_FSAVE && SEEN_VECTOR == 0));
        HOSTILE = true;
        let (result, edi, _) = kill_self(SIGUSR1, 7, 0);
        HOSTILE = false;
        let (flags, cs, fs): (u32, u32, u32);
        asm!("pushfd", "pop {0}", "mov {1:e}, cs", "mov {2:e}, fs", out(reg) flags, out(reg) cs, out(reg) fs);
        let held = result == 1234 && edi == 7 && HITS == 3;
        let safe = flags & 0x2_3100 == 0 && flags & 0x200 != 0 && cs & 0xFFFF == 0x3B && fs & 0xFFFF == 0;
        printf(c"libc: sigreturn sanitised %s\n".as_ptr(), word(held && safe));
        bad
    }
}

unsafe fn masks() {
    unsafe {
        let mut bad = 0;
        let before = HITS;
        let set = [1u32 << (SIGUSR1 - 1), 0];
        let mut pending = [0u32; 2];
        bad += (syscall(175, 0, set.as_ptr(), 0, 8) != 0) as u32;
        raise(SIGUSR1);
        bad += (HITS != before || syscall(176, pending.as_mut_ptr(), 8) != 0 || pending[0] != set[0]) as u32;
        let mut old = 0u32;
        bad += (syscall(126, 1, set.as_ptr(), &mut old as *mut u32) != 0 || old != set[0] || HITS != before + 1) as u32;
        printf(c"libc: sigmask %s\n".as_ptr(), word(bad == 0));
        // the signal stack
        let stack = [(&raw mut STACK) as usize, 0, 16384];
        let mut worse = (sigaltstack(stack.as_ptr(), null_mut()) != 0) as u32;
        worse += !catch(SIGUSR1, informed as *const () as usize, SA_SIGINFO | SA_ONSTACK) as u32;
        raise(SIGUSR1);
        let base = (&raw const STACK) as usize;
        worse += !(base..base + 16384).contains(&(&raw const SEEN_STACK).read()) as u32;
        printf(c"libc: sigaltstack %s\n".as_ptr(), word(worse == 0));
        // impossible arguments
        let action = [0u32; 5];
        let refusals = refused(syscall(174, SIGUSR1, action.as_ptr(), 0, 4), EINVAL)
            && refused(syscall(174, SIGUSR1, 0xFFFF_FFF0u32, 0, 8), EFAULT)
            && refused(syscall(174, SIGKILL, action.as_ptr(), 0, 8), EINVAL)
            && refused(syscall(238, 0, 0), EINVAL)
            && refused(syscall(238, 999_999, 0), ESRCH)
            && refused(syscall(270, getpid() + 1000, gettid(), 0), ESRCH)
            && syscall(270, getpid(), gettid(), 0) == 0;
        printf(c"libc: signal arguments %s\n".as_ptr(), word(refusals));
    }
}

/// Children that return from a signal that never was, or have a handler without a way back: each must die of SIGSEGV.
unsafe fn forged() {
    unsafe {
        let mut frame = [0u32; 64];
        frame[14] = 0xFFFF_FFF0; // eip
        frame[16] = u32::MAX; // eflags
        let cases: [(u32, usize); 3] = [(119, frame.as_ptr() as usize), (173, 0x10), (119, 0xFFFF_FFF0)];
        let mut bad = 0;
        for (number, stack) in cases {
            let pid = fork();
            if pid == 0 {
                asm!("mov esp, {0}", "int 0x80", "ud2", in(reg) stack, in("eax") number, options(noreturn));
            }
            let mut status = 0;
            bad += (waitpid(pid, &mut status, 0) != pid || status != 11) as u32;
        }
        let pid = fork();
        if pid == 0 {
            let action = [informed as *const () as usize as u32, 0, 0, 0, 0];
            syscall(174, SIGUSR1, action.as_ptr(), 0, 8);
            raise(SIGUSR1);
            _exit(0);
        }
        let mut status = 0;
        bad += (waitpid(pid, &mut status, 0) != pid || status != 11) as u32;
        printf(c"libc: forged frames %s\n".as_ptr(), word(bad == 0));
    }
}

static mut WORKER_TID: c_int = 0;
static mut MAIN: usize = 0;

extern "C" fn target(_: *mut u8) -> *mut u8 {
    unsafe {
        (&raw mut WORKER_TID).write_volatile(gettid());
        // no system call: the signal arrives with a timer interrupt
        while (&raw const HITS).read_volatile() == 0 {}
        let seen = SEEN_TID == gettid();
        (&raw mut HITS).write_volatile(0);
        pthread_kill(MAIN, SIGUSR1);
        seen as usize as *mut u8
    }
}

/// pthread_kill to a chosen thread, in both directions.
unsafe fn directed() {
    unsafe {
        catch(SIGUSR1, informed as *const () as usize, SA_SIGINFO);
        HITS = 0;
        MAIN = pthread_self();
        let mut thread = 0;
        let mut ok = pthread_create(&mut thread, null(), target, null_mut()) == 0;
        while (&raw const WORKER_TID).read_volatile() == 0 {
            sched_yield();
        }
        ok &= pthread_kill(thread, SIGUSR1) == 0;
        let mut seen = null_mut();
        ok &= pthread_join(thread, &mut seen) == 0 && !seen.is_null();
        ok &= (&raw const HITS).read_volatile() == 1 && SEEN_TID == gettid();
        printf(c"libc: pthread_kill %s\n".as_ptr(), word(ok));
    }
}

unsafe fn waitid_checks() {
    unsafe {
        let mut bad = 0;
        let mut info = [0u32; 32];
        let pid = fork();
        if pid == 0 {
            _exit(5);
        }
        let exited = |info: &[u32; 32]| info[0] == 17 && info[2] == 1 && info[3] == pid as u32 && info[5] == 5;
        // WNOWAIT leaves it to be collected once more
        bad += (syscall(284, 1, pid, info.as_mut_ptr(), 0x0100_0004, 0) != 0 || !exited(&info)) as u32;
        bad += (syscall(284, 0, 0, info.as_mut_ptr(), 4, 0) != 0 || !exited(&info)) as u32;
        bad += !refused(syscall(284, 0, 0, info.as_mut_ptr(), 4, 0), ECHILD) as u32;
        let pid = fork();
        if pid == 0 {
            loop {
                pause();
            }
        }
        bad += (syscall(284, 1, pid, info.as_mut_ptr(), 5, 0) != 0 || info[3] != 0) as u32; // WNOHANG
        bad += !refused(syscall(284, 1, pid, 0xFFFF_FFF0u32, 4, 0), EFAULT) as u32;
        bad += !refused(syscall(284, 1, pid, info.as_mut_ptr(), 0, 0), EINVAL) as u32;
        kill(pid, SIGKILL);
        bad += (syscall(284, 1, pid, info.as_mut_ptr(), 4, 0) != 0 || info[2] != 2 || info[5] != 9) as u32;
        printf(c"libc: waitid %s\n".as_ptr(), word(bad == 0));
    }
}

extern "C" fn forker(_: *mut u8) -> *mut u8 {
    unsafe {
        let pid = fork();
        if pid == 0 {
            _exit(3);
        }
        let mut status = 0;
        (waitpid(pid, &mut status, 0) == pid && status == 3 << 8) as usize as *mut u8
    }
}

extern "C" fn sleeper(_: *mut u8) -> *mut u8 {
    unsafe {
        loop {
            pause();
        }
    }
}

extern "C" fn execer(_: *mut u8) -> *mut u8 {
    unsafe {
        let argv = [c"xlibc.elf".as_ptr(), c"execd".as_ptr(), null()];
        execv(c"xlibc.elf".as_ptr(), argv.as_ptr());
        _exit(99)
    }
}

/// fork from a second thread, and execve from one while others run and wait.
unsafe fn from_threads() {
    unsafe {
        let mut thread = 0;
        let mut result = null_mut();
        let forked = pthread_create(&mut thread, null(), forker, null_mut()) == 0
            && pthread_join(thread, &mut result) == 0
            && !result.is_null();
        printf(c"libc: thread fork %s\n".as_ptr(), word(forked));
        let pid = fork();
        if pid == 0 {
            pthread_create(&mut thread, null(), sleeper, null_mut());
            pthread_create(&mut thread, null(), execer, null_mut());
            loop {
                sched_yield();
            }
        }
        let mut status = 0;
        let execd = waitpid(pid, &mut status, 0) == pid && status == 9 << 8;
        printf(c"libc: thread exec %s\n".as_ptr(), word(execd));
    }
}

pub unsafe fn run() {
    unsafe {
        frames();
        masks();
        forged();
        directed();
        waitid_checks();
        from_threads();
    }
}
