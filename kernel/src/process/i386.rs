//! The system calls of 32 bit programs (`int 0x80`, i386 numbers): each is rewritten to the 64 bit one, a pointer to
//! where the kernel sees it, and handled by `syscall`. Only calls whose structures look the same on both are passed
//! on; what is not listed answers ENOSYS, which a C library takes as "use the older call".

use super::sigfault::restartable32;
use super::sigfault::restarts_unhandled32;
use super::signals::{After, killed_for};
use super::*;
use crate::cpu::UserDesc;

/// The i386 number, the 64 bit one and which of the six arguments are pointers (bit n: argument n).
const CALLS: &[(u32, u64, u8)] = &[
    (1, 60, 0),    // exit
    (3, 0, 2),     // read
    (4, 1, 2),     // write
    (5, 2, 1),     // open
    (6, 3, 0),     // close
    (10, 87, 1),   // unlink
    (20, 39, 0),   // getpid
    (33, 21, 1),   // access
    (38, 82, 3),   // rename
    (39, 83, 1),   // mkdir
    (40, 84, 1),   // rmdir
    (41, 32, 0),   // dup
    (42, 22, 1),   // pipe
    (45, 12, 1),   // brk
    (54, 16, 4),   // ioctl
    (63, 33, 0),   // dup2
    (91, 11, 1),   // munmap
    (122, 63, 1),  // uname
    (125, 10, 1),  // mprotect
    (380, 329, 1), // pkey_mprotect, pkey_alloc, pkey_free
    (381, 330, 0),
    (382, 331, 0),
    (145, 19, 2),  // readv (32 bit vectors, see `vectored`)
    (146, 20, 2),  // writev
    (118, 74, 0),  // fsync
    (133, 81, 0),  // fchdir
    (136, 135, 0), // personality
    (12, 80, 1),   // chdir
    (37, 62, 0),   // kill
    (27, 37, 0),   // alarm
    // the ids and capabilities of root (extra.rs)
    (203, 113, 0),
    (204, 114, 0),
    (208, 117, 0),
    (210, 119, 0),
    (213, 105, 0),
    (214, 106, 0),
    (184, 125, 0b11),
    (185, 126, 0b11),
    (64, 110, 0),       // getppid
    (158, 24, 0),       // sched_yield
    (168, 7, 1),        // poll
    (220, 217, 2),      // getdents64
    (221, 72, 0),       // fcntl64
    (295, 257, 2),      // openat
    (183, 79, 1),       // getcwd
    (192, 9, 1),        // mmap2
    (199, 102, 0),      // getuid32
    (200, 104, 0),      // getgid32
    (201, 107, 0),      // geteuid32
    (202, 108, 0),      // getegid32
    (219, 28, 1),       // madvise
    (224, 186, 0),      // gettid
    (252, 231, 0),      // exit_group
    (258, 218, 1),      // set_tid_address
    (355, 318, 1),      // getrandom
    (356, 319, 1),      // memfd_create
    (93, 77, 0),        // ftruncate
    (336, 298, 1),      // perf_event_open: perf_event_attr is the same for both
    (403, 228, 2),      // clock_gettime64
    (414, 271, 0b1101), // ppoll_time64 (a 64 bit timespec, as the 64 bit call takes it)
    // what a dynamic linker and a newer C library use
    (85, 89, 0b11),      // readlink
    (163, 25, 0b10001),  // mremap (the new address with MREMAP_FIXED)
    (305, 267, 0b110),   // readlinkat
    (307, 269, 2),       // faccessat
    (330, 292, 0),       // dup3
    (331, 293, 1),       // pipe2
    (340, 302, 0b1100),  // prlimit64
    (383, 332, 0b10010), // statx: the same layout on both
    (439, 439, 2),       // faccessat2
    // epoll_event is packed to 12 bytes on both; signal sets and signalfd records are the same too
    (254, 213, 0),       // epoll_create
    (255, 233, 0b1000),  // epoll_ctl
    (256, 232, 2),       // epoll_wait
    (319, 281, 0b10010), // epoll_pwait
    (329, 291, 0),       // epoll_create1
    (321, 282, 2),       // signalfd
    (327, 289, 2),       // signalfd4
    (323, 284, 0),       // eventfd
    (328, 290, 0),       // eventfd2
    (322, 283, 0),       // timerfd_create
    (410, 287, 2),       // timerfd_gettime64
    (411, 286, 0b1100),  // timerfd_settime64
];

/// Handles `int 0x80` from a 32 bit program. True if the thread has ended. Interrupts are off.
pub fn syscall32(frame: &mut Frame) -> bool {
    // a 16 or 32 bit Windows program's calls are its own, whatever code segment it jumped to
    if let Some(ended) = super::win32::syscall(frame) {
        return ended;
    }
    if let Some(ended) = super::win16::syscall(frame) {
        return ended;
    }
    if let Some(process) = current() {
        cpu::sti();
        // the entry stop of a traced thread, with the program's own registers
        let traced = process.own.traced.load(Ordering::Acquire) != 0;
        let skipped = traced && super::trace::syscall_enter(process, frame, true);
        cpu::cli();
        if skipped {
            return killed(frame);
        }
    }
    let saved = frame.saved;
    // eax; arguments ebx, ecx, edx, esi, edi, ebp. The upper halves of the registers mean nothing.
    let number = saved[14] as u32;
    let raw = [13, 12, 11, 10, 9, 8].map(|i: usize| saved[i] as u32 as u64);
    if let Some(ended) =
        super::i386_proc::handle(frame, number, raw).or_else(|| super::signals32::handle(frame, number, raw))
    {
        return ended;
    }
    if let Some(result) = super::i386_calls::translated(number, raw) {
        frame.saved[14] = result as u32 as u64;
        let mut after = After::default();
        if result == EINTR && super::i386_sock::covers(number) && super::i386_sock::restarts(number, raw) {
            after.restart = Some(number as u64);
        } else if result == EINTR && restarts_unhandled32(number) {
            after.quiet = Some(number as u64);
        }
        return killed_for(current(), frame, after);
    }
    let mut a = [13, 12, 11, 10, 9, 8].map(|i: usize| saved[i] as u32 as u64);
    let answer = match number {
        243 => Some(set_thread_area(a[0])),
        311 => Some(0), // set_robust_list: accepted
        347 | 348 => Some(vm_transfer32(a, number == 348)),
        _ => None,
    };
    let call = CALLS.iter().find(|c| c.0 == number);
    let (None, Some(&(_, native, pointers))) = (answer, call) else {
        frame.saved[14] = answer.unwrap_or(ENOSYS) as u32 as u64;
        return killed(frame);
    };
    for (i, value) in a.iter_mut().enumerate() {
        if pointers >> i & 1 != 0 && *value != 0 {
            *value += BASE; // null stays null
        }
    }
    // arguments that are signed ints: a negative one must stay negative in 64 bits
    let signed: &[usize] = match number {
        37 => &[0, 1],                       // kill(pid, signal)
        168 => &[2],                         // poll timeout
        256 | 319 => &[3],                   // epoll_wait timeout
        295 | 305 | 307 | 383 | 439 => &[0], // directory (AT_FDCWD is -100)
        321 | 327 => &[0],                   // signalfd descriptor (-1: a new one)
        192 => &[4],                         // mmap2 descriptor (-1 for anonymous memory)
        336 => &[1, 2, 3],                   // perf_event_open: process, processor, group
        _ => &[],
    };
    for &i in signed {
        a[i] = a[i] as u32 as i32 as i64 as u64;
    }
    if number == 192 {
        a[5] *= PAGE; // mmap2 counts the offset in pages
    }
    // rdi, rsi, rdx, r10, r8, r9
    for (register, value) in [9, 10, 11, 5, 7, 6].into_iter().zip(a) {
        frame.saved[register] = value;
    }
    frame.saved[14] = native;
    let ended = syscall(frame);
    let mut after = After::default();
    if !ended {
        // the low half is right for addresses too (BASE is a multiple of 4 GiB) and for -errno
        let result = frame.saved[14] as u32 as u64;
        frame.saved = saved;
        frame.saved[14] = result;
        let timed = matches!(number, 3 | 145) && timed_receive(raw[0]);
        let interrupted = result as u32 as i32 as i64 == EINTR;
        if interrupted && restartable32(number, saved[10] as u32 as u64) && !timed {
            after.restart = Some(number as u64);
        } else if interrupted && restarts_unhandled32(number) {
            after.quiet = Some(number as u64);
        }
    }
    // signals only now: `syscall` leaves them to this, a handler must not see the translated registers
    ended || killed_for(current(), frame, after)
}

/// `process_vm_readv` and `writev` of a 32 bit program.
fn vm_transfer32(a: [u64; 6], write: bool) -> i64 {
    let Some(process) = current() else { return ENOSYS };
    // SAFETY: the process outlives the call (`run` waits for its threads), as in `syscall`
    let own: &Own = unsafe { &*Arc::as_ptr(&process.own) };
    cpu::sti();
    own.lock();
    let at = |value: u64| if value == 0 { 0 } else { BASE + value };
    let result = process.vm_transfer([a[0], at(a[1]), a[2], at(a[3]), a[4], a[5]], write, true);
    own.unlock();
    cpu::cli();
    result
}

/// Is `descriptor` a socket with a receive timeout, whose `read` does not start again?
fn timed_receive(descriptor: u64) -> bool {
    let Some(process) = current() else { return false };
    cpu::sti();
    // SAFETY: the process outlives the call (`run` waits for its threads), as in `syscall`
    let own: &Own = unsafe { &*Arc::as_ptr(&process.own) };
    own.lock();
    let timed = process.has_receive_timeout(0, descriptor);
    own.unlock();
    cpu::cli();
    timed
}

/// set_thread_area: the program's thread local storage, a data segment that it then loads into GS.
fn set_thread_area(pointer: u64) -> i64 {
    let Some(process) = current() else { return EFAULT };
    let pointer = BASE + pointer;
    if !process.accessible(pointer, 16, true) {
        return EFAULT;
    }
    let [entry, base, limit, flags] = usercopy::read::<[u32; 4]>(pointer);
    let Some(descriptor) = (UserDesc { entry, base, limit, flags }).descriptor() else { return EINVAL };
    task::set_tls(descriptor);
    usercopy::write(pointer, crate::cpu::TLS_ENTRY);
    0
}
