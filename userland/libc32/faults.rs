//! CPU faults as signals, `rt_sigsuspend`, `SA_RESTART` and SIGCHLD in a 32 bit program.

use super::signals::Action;
use super::*;
use core::arch::asm;
use core::ptr::{null, null_mut};

const SIGILL: c_int = 4;
const SIGTRAP: c_int = 5;
const SIGFPE: c_int = 8;
const SIGUSR1: c_int = 10;
const SIGSEGV: c_int = 11;
const SIGCHLD: c_int = 17;
const SA_SIGINFO: i32 = 4;
const SA_ONSTACK: i32 = 0x0800_0000;
const SA_RESTART: i32 = 0x1000_0000;

unsafe extern "C" {
    fn pipe(ends: *mut c_int) -> c_int;
    fn write(descriptor: c_int, buffer: *const u8, count: usize) -> isize;
    fn usleep(microseconds: u32) -> c_int;
    fn sigsuspend(mask: *const [u32; 32]) -> c_int;
}

/// Words of the ucontext: the registers of `sigcontext` start at 5.
const ECX: usize = 15;
const TRAPNO: usize = 17;
const EIP: usize = 19;

static mut SEEN: [u32; 8] = [0; 8];
static mut ALT: [u8; 16384] = [0; 16384];

/// Keeps what it was told and goes on at the address the faulting code left in ecx (not for int3: eip is past it).
extern "C" fn faulted(signal: c_int, info: *const u32, context: *mut u32) {
    unsafe {
        let words = [signal as u32, *info.add(2), *info.add(3), *context.add(TRAPNO)];
        (&raw mut SEEN).cast::<[u32; 4]>().write_volatile(words);
        if signal != SIGTRAP {
            *context.add(EIP) = *context.add(ECX);
        }
    }
}

fn seen() -> [u32; 4] {
    unsafe { (&raw const SEEN).cast::<[u32; 4]>().read_volatile() }
}

unsafe fn catch(signal: c_int, handler: usize, flags: i32) {
    let action = Action::new(handler, flags);
    unsafe { sigaction(signal, &action, null_mut()) };
}

unsafe fn faults() {
    unsafe {
        for signal in [SIGILL, SIGTRAP, SIGFPE, SIGSEGV] {
            catch(signal, faulted as *const () as usize, SA_SIGINFO);
        }
        asm!("lea ecx, [2f]", "mov dword ptr [0x10], 1", "2:", out("ecx") _);
        let segv = seen() == [11, 1, 0x10, 14];
        asm!("lea ecx, [2f]", "div edi", "2:", inout("eax") 1 => _, inout("edx") 0 => _, in("edi") 0, out("ecx") _);
        let fpe = seen()[..2] == [8, 1] && seen()[3] == 0;
        asm!("lea ecx, [2f]", "ud2", "2:", out("ecx") _);
        let ill = seen()[..2] == [4, 2] && seen()[3] == 6;
        asm!("int3");
        let trap = seen()[..2] == [5, 128] && seen()[3] == 3;
        printf(c"libc: faults %d %d %d %d\n".as_ptr(), segv as c_int, fpe as c_int, ill as c_int, trap as c_int);
    }
}

extern "C" fn overflowed(_: c_int, _: *const u32, _: *mut u32) {
    let local = 0u8;
    let base = (&raw const ALT) as usize;
    let inside = (base..base + 16384).contains(&(core::hint::black_box(&local) as *const u8 as usize));
    unsafe { _exit(if inside { 21 } else { 22 }) }
}

#[allow(unconditional_recursion)]
fn deeper(n: u32) -> u32 {
    let buffer = core::hint::black_box([n; 256]);
    deeper(n + 1) + buffer[17]
}

/// Runs `child` in a forked process and gives back its wait status.
unsafe fn status_of(child: unsafe fn()) -> c_int {
    unsafe {
        let pid = fork();
        if pid == 0 {
            child();
            _exit(0);
        }
        let mut status = -1;
        waitpid(pid, &mut status, 0);
        status
    }
}

unsafe fn stack_overflow() {
    unsafe {
        let stack = [(&raw mut ALT) as usize, 0, 16384];
        sigaltstack(stack.as_ptr(), null_mut());
        catch(SIGSEGV, overflowed as *const () as usize, SA_SIGINFO | SA_ONSTACK);
        core::hint::black_box(deeper(0));
    }
}

unsafe fn unhandled() {
    unsafe {
        catch(SIGSEGV, 0, 0);
        asm!("mov dword ptr [0x10], 1");
    }
}

unsafe fn blocked() {
    unsafe {
        catch(SIGFPE, faulted as *const () as usize, SA_SIGINFO);
        let set = [1u32 << (SIGFPE - 1), 0];
        syscall(175, 0, set.as_ptr(), 0, 8);
        asm!("div edi", inout("eax") 1 => _, inout("edx") 0 => _, in("edi") 0);
    }
}

unsafe fn fatal() {
    unsafe {
        let alt = status_of(stack_overflow);
        let plain = status_of(unhandled);
        let masked = status_of(blocked);
        printf(c"libc: fatal faults %d %d %d\n".as_ptr(), alt >> 8, plain, masked);
    }
}

extern "C" fn counted(_: c_int) {
    unsafe { SEEN[4] += 1 }
}

/// A read from an empty pipe that a signal interrupts, then gets a byte.
unsafe fn read_across_signal(flags: i32) -> (isize, c_int) {
    unsafe {
        catch(SIGUSR1, counted as *const () as usize, flags);
        let mut ends = [0; 2];
        pipe(ends.as_mut_ptr());
        let parent = getpid();
        let pid = fork();
        if pid == 0 {
            usleep(100_000);
            kill(parent, SIGUSR1);
            usleep(200_000);
            write(ends[1], b"x".as_ptr(), 1);
            _exit(0);
        }
        let mut byte = 0u8;
        let got = read(ends[0], &mut byte, 1);
        let error = if got < 0 { *__errno_location() } else { 0 };
        waitpid(pid, null_mut(), 0);
        close(ends[0]);
        close(ends[1]);
        (got, error)
    }
}

extern "C" fn child_gone(_: c_int, info: *const u32, _: *mut u32) {
    unsafe {
        SEEN[5] = *info.add(2);
        SEEN[6] = *info.add(3);
        SEEN[7] = *info.add(5);
    }
}

unsafe fn suspend_and_child() {
    unsafe {
        catch(SIGCHLD, child_gone as *const () as usize, SA_SIGINFO);
        let set = [1u32 << (SIGCHLD - 1), 0];
        syscall(175, 0, set.as_ptr(), 0, 8);
        let pid = fork();
        if pid == 0 {
            _exit(6);
        }
        let empty = [0u32; 32];
        let result = sigsuspend(&empty);
        let interrupted = result == -1 && *__errno_location() == 4;
        let mut mask = [0u32; 2];
        syscall(175, 0, null::<u32>(), mask.as_mut_ptr(), 8);
        let told = (&raw const SEEN).read_volatile();
        let child = told[5] == 1 && told[6] == pid as u32 && told[7] == 6;
        printf(c"libc: sigsuspend %s sigchld %s\n".as_ptr(), word(interrupted && mask == set), word(child));
        waitpid(pid, null_mut(), 0);
    }
}

pub unsafe fn run() {
    unsafe {
        faults();
        fatal();
        let (got, _) = read_across_signal(SA_RESTART);
        let restarted = got == 1 && (&raw const SEEN).read_volatile()[4] == 1;
        let (got, error) = read_across_signal(0);
        let interrupted = got == -1 && error == 4 && (&raw const SEEN).read_volatile()[4] == 2;
        printf(c"libc: restart %s interrupt %s\n".as_ptr(), word(restarted), word(interrupted));
        suspend_and_child();
    }
}
