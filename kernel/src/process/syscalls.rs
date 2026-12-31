//! The Linux system call dispatcher.

use super::sigfault::restartable;
use super::signals::After;
use super::*;

/// Random bytes for the auxiliary vector and `getrandom`.
pub(super) fn random_bytes<const N: usize>() -> [u8; N] {
    crate::rng::bytes()
}

fn a_op(op: u64) -> u64 {
    op & 127
}

fn d_val(value: u64) -> u64 {
    value
}

fn e_timeout(pointer: u64) -> u64 {
    pointer
}

/// Handles `syscall`. True if the thread has ended. Interrupts are off on entry
/// and on return.
pub fn syscall(frame: &mut Frame) -> bool {
    let Some(process) = current() else { return false };
    // the process outlives this call: `run` waits for all its threads
    let own: &Own = unsafe { &*Arc::as_ptr(&process.own) };
    cpu::sti();
    // a traced thread stops at the entry; the tracer may change the call or skip it
    if frame.cs != cpu::USER32_CODE && !process.windows && own.traced.load(Ordering::Acquire) != 0 {
        if super::trace::syscall_enter(process, frame, false) {
            cpu::cli();
            return killed_for(Some(process), frame, After::default());
        }
    }
    // rax; arguments rdi, rsi, rdx, r10
    let number = frame.saved[14];
    let (a, b, c, d) = (frame.saved[9], frame.saved[10], frame.saved[11], frame.saved[5]);
    let (e, f) = (frame.saved[7], frame.saved[6]); // r8, r9
    // These touch nothing of the process that another thread could change, so
    // threads do not wait for each other in them (futex, clocks, sleep, ids).
    if process.windows {
        return winapi::dispatch(process, own, frame);
    }
    let free = matches!(number, 24 | 35 | 230 | 39 | 186 | 202 | 28 | 204 | 228 | 318 | 96 | 158 | 218);
    if !free {
        own.lock();
    }
    if number == 60 || number == 231 {
        if own.traced.load(Ordering::Acquire) != 0 {
            own.unlock();
            process.trace_exit(frame, a as i32 & 0xFF);
            own.lock();
        }
        process.thread_exit(number == 231, a as i32 & 0xFF);
        own.unlock();
        super::dri::drain();
        cpu::cli();
        task::exit_user();
        return true;
    }
    let mut after = After::default();
    let result: i64 = match number {
        0 => process.read(a, b, c),
        1 => process.write(a, b, c),
        2 => {
            let opened = process.open(a, b);
            process.close_on_exec(opened, b & O_CLOEXEC != 0)
        }
        // openat, relative to the current directory only (AT_FDCWD)
        257 => {
            let opened = if a as i32 == -100 { process.open(b, c) } else { process.open_at(a, b, c) };
            process.close_on_exec(opened, c & O_CLOEXEC != 0)
        }
        80 => process.chdir(a),
        81 => process.fchdir(a),
        332 => process.statx(a, b, c, e),
        3 => {
            let closed = process.close(a);
            process.reap_sockets();
            closed
        }
        22 => process.pipe(a, 0),
        293 => process.pipe(a, b),
        32 => process.duplicate(a, None),
        33 => {
            let new = process.duplicate(a, Some(b));
            process.reap_sockets();
            new
        }
        292 if a != b => {
            let new = process.duplicate(a, Some(b));
            process.reap_sockets();
            process.close_on_exec(new, c & O_CLOEXEC != 0)
        }
        292 => EINVAL, // dup3 with the same descriptor twice
        // fcntl: duplicate, and flags that mean nothing here
        298 => process.perf_event_open([a, b, c, d, e]),
        72 if matches!(b, 4 | 8 | 10 | 15) && process.perf_of(a).is_some() => {
            process.perf_fcntl(a, b, c).unwrap_or(EINVAL)
        }
        72 => match b {
            0 => process.duplicate_from(a, None, c),
            1030 => {
                let new = process.duplicate_from(a, None, c);
                process.close_on_exec(new, true)
            }
            1 => process.closes_on_exec(a),
            3 => process.status_flags(a),
            2 => {
                process.close_on_exec(a as i64, c & 1 != 0);
                0
            }
            4 => process.set_status_flags(a, c),
            1033 => process.memfd_seals(a, Some(c)),
            1034 => process.memfd_seals(a, None),
            _ => EINVAL,
        },
        5 => process.fstat(a, b),
        // stat, lstat, newfstatat with a path, access
        4 => process.stat_path(a, b, true),
        6 => process.stat_path(a, b, false),
        262 => process.stat_at(a, b, c, d),
        21 => process.access_at(-100i64 as u64, a, b),
        217 => process.getdents(a, b, c),
        // epoll, eventfd, timerfd, signalfd and sendfile (epoll.rs, fds.rs, signalfd.rs, sendfile.rs)
        213 | 291 => process.epoll_create(a, number == 291),
        233 => process.epoll_ctl(a, b, c, d),
        282 => process.signalfd(a, b, c, 0),
        289 => process.signalfd(a, b, c, d),
        232 => process.epoll_wait(a, b, c, d, 0, 8),
        281 => process.epoll_wait(a, b, c, d, e, f),
        284 => process.eventfd(a, 0),
        290 => process.eventfd(a, b),
        283 => process.timerfd_create(a, b),
        286 => process.timerfd_settime(a, b, c, d),
        287 => process.timerfd_gettime(a, b),
        40 => process.sendfile(a, b, c, d),
        19 => process.vectored(false, a, b, c),
        20 => process.vectored(true, a, b, c),
        // poll, ppoll, select, pselect6 (poll.rs); pselect6 has its mask in a pointer pair, so no mask is passed
        7 => process.poll(a, b, c, false, 0, 8),
        271 => process.poll(a, b, c, true, d, e),
        23 => process.select(a, [b, c, d], e, true, 0),
        270 if f == 0 || process.accessible(f, 16, false) => {
            let mask = if f == 0 { 0 } else { usercopy::read(f) };
            process.select(a, [b, c, d], e, false, mask)
        }
        270 => EFAULT,
        12 => process.set_brk(a),
        10 => process.protect(a, b, c),
        11 => process.munmap(a, b),
        13 => process.sigaction(a, b, c),
        14 => process.sigprocmask(a, b, c),
        15 => process.sigreturn(frame),
        62 => process.send_signal(a as i64, b),
        // rt_sigsuspend
        130 if b != 8 => EINVAL,
        130 => match process.take::<8>(a) {
            Some(mask) => {
                let (result, old) = process.suspend(u64::from_le_bytes(mask));
                after.restore = Some(old);
                result
            }
            None => EFAULT,
        },
        200 => process.send_thread_signal(None, a as i32 as i64, b),
        234 => process.send_thread_signal(Some(a as i32 as i64), b as i32 as i64, c),
        // pause: until a signal comes
        34 => {
            while !process.interrupted() {
                process.sleep_unlocked(key(&process.own.pending));
            }
            EINTR
        }
        16 => process.socket_ioctl(a, b, c).unwrap_or_else(|| process.ioctl(a, b, c)),
        137 => process.statfs(a, b),
        138 => process.fstatfs(a, b),
        41..=55 | 288 | 299 | 307 => process.socket_call(number, [a, b, c, d, e, f]),
        // uname
        63 if process.accessible(a, 390, true) => {
            let mut fields = [0u8; 390];
            for (i, text) in ["Linux", "derpos", "5.10.0-derpos", "DerpOS", "x86_64", "(none)"].iter().enumerate() {
                fields[i * 65..i * 65 + text.len()].copy_from_slice(text.as_bytes());
            }
            usercopy::write_slice(a, &fields[..390]);
            0
        }
        // sysinfo: uptime, memory (in bytes, mem_unit 1)
        99 if process.accessible(a, 112, true) => {
            let (free, total) = mem::stats();
            let mut out = [0u64; 14];
            out[0] = cpu::ticks() / cpu::TIMER_HZ;
            out[4] = total as u64;
            out[5] = free as u64;
            out[10] = 1; // procs
            out[13] = 1; // mem_unit, at byte 104
            usercopy::write_slice(a, &out[..14]);
            0
        }
        // getcwd: files are all found from the shell's directory, shown as "/"
        79 => process.getcwd(a, b),
        // gettimeofday and clock_gettime
        96 if process.accessible(a, 16, true) => {
            usercopy::write(a, [crate::clock::unix_time(), 0]);
            0
        }
        228 if process.accessible(b, 16, true) && a <= 7 => {
            let ticks = cpu::ticks();
            let (seconds, nanoseconds) = if a == 0 || a == 5 || a == 8 {
                (crate::clock::unix_time(), ticks % cpu::TIMER_HZ * (1_000_000_000 / cpu::TIMER_HZ))
            } else {
                (ticks / cpu::TIMER_HZ, ticks % cpu::TIMER_HZ * (1_000_000_000 / cpu::TIMER_HZ))
            };
            usercopy::write(b, [seconds, nanoseconds]);
            0
        }
        // getrandom: not for cryptography
        318 if b <= 1 << 20 && process.accessible(a, b, true) => {
            let mut done = 0;
            while done < b {
                let chunk = random_bytes::<64>();
                let n = (b - done).min(64) as usize;
                usercopy::write_slice(a + done, &chunk[..n]);
                done += n as u64;
            }
            b as i64
        }
        // user ids: everything runs as root
        102 | 104 | 107 | 108 => 0,
        110 => process.parent_id() as i64,
        // set_tid_address and set_robust_list
        218 => {
            task::set_clear_tid(a);
            task::current_tid() as i64
        }
        273 => 0,
        // chmod, fchmod, chown, fchown, lchown, umask, utime, utimes, utimensat, fchmodat: accepted, nothing is kept
        91 | 93 | 95 => 0,
        // by path: the file has to exist (touch creates it when this says it does not)
        90 | 92 | 94 | 132 | 235 => process.exists(a),
        268 | 280 | 261 if b != 0 => process.exists(b),
        280 | 261 | 268 => 0,
        8 => process.seek(a, b, c),
        17 => process.pread(a, b, c, d),
        87 => process.change(a, Request::Remove),
        263 => process.change_at(a, b, Request::Remove),
        84 => process.change(a, Request::Remove),
        83 => process.change(a, Request::Mkdir),
        258 => process.change_at(a, b, Request::Mkdir),
        82 => process.rename(a, b),
        264 | 316 if a as i32 == -100 && c as i32 == -100 => process.rename(b, d),
        77 => process.truncate(a, b),
        74 | 75 => process.sync_file(a),
        9 => process.mmap(a, b, c, d, e, f),
        24 => {
            task::yield_now();
            0
        }
        // nanosleep, and clock_nanosleep for a relative time
        35 | 230 if number == 35 || b == 0 => {
            let at = if number == 35 { a } else { c };
            if process.accessible(at, 16, false) {
                let [seconds, nanoseconds] = usercopy::read::<[u64; 2]>(at);
                let ticks =
                    seconds.min(3600) * cpu::TIMER_HZ + nanoseconds.min(999_999_999) / (1_000_000_000 / cpu::TIMER_HZ);
                let until = cpu::ticks() + ticks;
                while cpu::ticks() < until && !process.interrupted() {
                    task::sleep(1);
                }
                let left = until.saturating_sub(cpu::ticks());
                let remaining = if number == 35 { b } else { d };
                if !process.interrupted() {
                    0
                } else if remaining == 0 {
                    EINTR
                } else {
                    // what was not slept, the part beyond the hour included
                    let whole = left / cpu::TIMER_HZ + seconds.saturating_sub(3600);
                    let part = left % cpu::TIMER_HZ * (1_000_000_000 / cpu::TIMER_HZ);
                    let out = [whole, part].map(u64::to_le_bytes);
                    if process.put(remaining, out.as_flattened()) != 0 { EFAULT } else { EINTR }
                }
            } else {
                EFAULT
            }
        }
        39 => process.id as i64,
        186 => task::current_tid() as i64,
        // CLONE_VM with CLONE_VFORK and not CLONE_THREAD (posix_spawn) is a fork here: the child has a copy
        56 if a & 0x100 == 0 || a & 0x14000 == 0x4000 => process.fork(frame, b),
        56 => process.spawn_thread(frame, a, b, c, d, e),
        57 | 58 => process.fork(frame, 0),
        59 => process.exec(frame, a, b, c),
        61 => process.wait(a, b, c),
        247 => process.waitid(a as i32 as i64, b as i32 as i64, c, d, e, false),
        // futex: wait, wake and their bit set forms
        202 => match a_op(b) {
            0 | 9 => process.futex_wait(a, d_val(c), e_timeout(d), b & 127 == 9, b & 256 != 0, b & 128 == 0),
            1 | 10 => process.futex_wake_as(a, c.min(1 << 20), b & 128 == 0),
            3 => process.futex_requeue(a, c, d, e, None, b & 128 == 0),
            4 => process.futex_requeue(a, c, d, e, Some(f as u32), b & 128 == 0),
            _ => ENOSYS,
        },
        28 => 0, // madvise
        // the CPUs the program may run on: all of them
        204 if b >= 8 && process.accessible(c, 8, true) => {
            let cpus = task::cpus().len().clamp(1, 64) as u32;
            usercopy::write(c, if cpus == 64 { u64::MAX } else { (1u64 << cpus) - 1 });
            8
        }
        101 => process.ptrace(a, b as i32 as i64, c, d, false),
        158 => process.arch_prctl(a, b),
        329 => process.pkey_mprotect(a, b, c, d),
        330 => process.pkey_alloc(a, b),
        331 => process.pkey_free(a),
        _ => process.extra_syscall(number, [a, b, c, d, e], frame.rsp),
    };
    let restart = result == EINTR && restartable(number, d) && !process.has_receive_timeout(number, a);
    if !free {
        own.unlock();
    }
    super::dri::drain(); // what this call closed or unmapped
    cpu::cli();
    frame.saved[14] = result as u64;
    if restart {
        after.restart = Some(number);
    }
    // a 32 bit program's call: `syscall32` delivers once its registers are back
    frame.cs != cpu::USER32_CODE && killed_for(Some(process), frame, after)
}
