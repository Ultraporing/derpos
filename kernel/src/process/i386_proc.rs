//! The i386 calls that make or wait for processes and threads: fork, vfork, execve, waitpid, wait4, clone and futex.
//! They keep the registers of the program as they are (the translation of `i386.rs` would overwrite the ones a child
//! has to start with) and move every user pointer to where the kernel sees it, null staying null.

use super::sigfault::restartable32;
use super::sigfault::restarts_unhandled32;
use super::signals::{After, killed_for};
use super::threads::futex_deadline;
use super::*;
use crate::cpu::{TLS_ENTRY, UserDesc};

const CLONE_VM: u64 = 0x100;
const CLONE_THREAD: u64 = 0x1_0000;
const CLONE_VFORK: u64 = 0x4000;
const CLONE_SETTLS: u64 = 0x8_0000;
const CLONE_PARENT_SETTID: u64 = 0x10_0000;
const CLONE_CHILD_CLEARTID: u64 = 0x20_0000;
const CLONE_CHILD_SETTID: u64 = 0x100_0000;
/// WNOHANG, WUNTRACED, __WNOTHREAD, __WALL, __WCLONE
const WAIT_OPTIONS: u64 = 1 | 2 | 0x2000_0000 | 0x4000_0000 | 0x8000_0000;
/// `struct rusage` of i386: two timevals and fourteen longs.
const RUSAGE32: u64 = 72;

/// Handles the i386 `number` if it is one of these; `a` holds the arguments as the program gave them (32 bit values).
/// `Some(true)` if the thread has ended. Interrupts are off on entry and on return.
pub(super) fn handle(frame: &mut Frame, number: u32, a: [u64; 6]) -> Option<bool> {
    if !matches!(number, 2 | 7 | 11 | 26 | 114 | 120 | 190 | 240) {
        return None;
    }
    let process = current()?;
    let at = |value: u64| if value == 0 { 0 } else { BASE + value };
    // SAFETY: the process outlives the call (`run` waits for its threads), as in `syscall`
    let own: &Own = unsafe { &*Arc::as_ptr(&process.own) };
    cpu::sti();
    let free = number == 240; // the futex touches nothing of the process that another thread could change
    if !free {
        own.lock();
    }
    let signed = |value: u64| value as u32 as i32 as i64 as u64;
    let result = match number {
        2 | 190 => process.fork(frame, 0),
        26 => {
            // where `data` is a pointer, it is moved to where the kernel sees it; `addr` is the tracee's
            let pointer = matches!(a[0], 1..=3 | 12..=15 | 18 | 19 | 0x4201..=0x4205 | 0x420A | 0x420B | 0x420E);
            let data = if pointer { at(a[3]) } else { a[3] };
            process.ptrace(a[0], signed(a[1]) as i64, a[2], data, true)
        }
        11 => process.exec(frame, at(a[0]), at(a[1]), at(a[2])),
        7 => process.wait4_32(signed(a[0]), at(a[1]), a[2], 0),
        114 => process.wait4_32(signed(a[0]), at(a[1]), a[2], at(a[3])),
        120 => process.clone32(frame, a),
        _ => process.futex32(a),
    };
    if !free {
        own.unlock();
    }
    cpu::cli();
    frame.saved[14] = result as u32 as u64;
    let mut after = After::default();
    if result == EINTR && restartable32(number, a[3]) {
        after.restart = Some(number as u64);
    } else if result == EINTR && restarts_unhandled32(number) {
        after.quiet = Some(number as u64);
    }
    Some(killed_for(current(), frame, after))
}

impl Process {
    /// wait4 and waitpid: `pid` is a signed value, `rusage` is filled with zeros (no usage is kept).
    fn wait4_32(&mut self, pid: u64, status: u64, options: u64, rusage: u64) -> i64 {
        if options & !WAIT_OPTIONS != 0 {
            return EINVAL;
        }
        if rusage != 0 && !self.accessible(rusage, RUSAGE32, true) {
            return EFAULT;
        }
        if status != 0 && !self.accessible(status, 4, true) {
            return EFAULT;
        }
        let result = self.wait(pid, status, options);
        if result > 0 && rusage != 0 {
            let _ = self.put(rusage, &[0; RUSAGE32 as usize]);
        }
        result
    }

    /// clone: a copy of the program (no CLONE_VM) or a new thread; `a` are ebx..ebp, so flags, stack, parent tid,
    /// the thread storage descriptor (a `user_desc`) and the child tid.
    fn clone32(&mut self, frame: &Frame, a: [u64; 6]) -> i64 {
        let (flags, stack, parent_tid, tls, child_tid) = (a[0], a[1], a[2], a[3], a[4]);
        // as for a 64 bit program: CLONE_VFORK without CLONE_THREAD (posix_spawn) is a fork, the child has a copy
        if flags & CLONE_VM == 0 || flags & (CLONE_VFORK | CLONE_THREAD) == CLONE_VFORK {
            return self.fork(frame, stack);
        }
        if flags & (CLONE_VM | CLONE_THREAD) != CLONE_VM | CLONE_THREAD {
            return ENOSYS;
        }
        // the new stack: the program wrote what the thread needs just below its top
        if stack < 4 || !self.accessible(BASE + stack - 4, 4, true) {
            return EINVAL;
        }
        let room = crate::limits::thread_room(self.own.live.load(Ordering::Acquire));
        let Some(slot) = room.then(task::reserve).flatten() else { return EAGAIN };
        let (mut descriptor, selectors) = task::segments32();
        if flags & CLONE_SETTLS != 0 {
            let Some([entry, base, limit, bits]) = self.take::<16>(BASE + tls).map(words) else { return EFAULT };
            let Some(new) = (UserDesc { entry, base, limit, flags: bits }).descriptor() else { return EINVAL };
            if !self.accessible(BASE + tls, 16, true) {
                return EFAULT;
            }
            descriptor = new;
            let _ = self.put(BASE + tls, &TLS_ENTRY.to_le_bytes()); // the slot the thread got
        }
        let tid_words = [(CLONE_PARENT_SETTID, parent_tid), (CLONE_CHILD_SETTID | CLONE_CHILD_CLEARTID, child_tid)];
        for (flag, address) in tid_words {
            if flags & flag != 0 && (address % 4 != 0 || !self.accessible(BASE + address, 4, true)) {
                return EFAULT;
            }
        }
        let clear = if flags & CLONE_CHILD_CLEARTID != 0 { BASE + child_tid } else { 0 };
        let pointer = self as *mut Process as usize;
        // counted before the thread can run: one that ends at once must not take the count below its start
        self.own.live.fetch_add(1, Ordering::AcqRel);
        let mut first = frame.thread_copy(stack);
        let born = super::trace::birth(self, &mut first, frame);
        let (handle, tid) =
            task::spawn_thread32(slot, first, self.root, self.compat_root, pointer, clear, (descriptor, selectors));
        self.own.targets.add(tid, handle.clone());
        super::trace::adopt(self, born, tid, self.id, self.own.clone());
        self.own.threads.lock().push(handle);
        for (flag, address) in [(CLONE_PARENT_SETTID, parent_tid), (CLONE_CHILD_SETTID, child_tid)] {
            if flags & flag != 0 {
                usercopy::write(BASE + address, tid);
            }
        }
        tid as i64
    }

    /// futex wait and wake with the 32 bit timespec (two 32 bit fields).
    fn futex32(&mut self, a: [u64; 6]) -> i64 {
        let (address, op, value) = (BASE + a[0], a[1], a[2]);
        match op & 127 {
            0 | 9 => {
                let mut deadline = None;
                if a[3] != 0 {
                    let Some([seconds, nanoseconds]) = self.take::<8>(BASE + a[3]).map(words) else { return EFAULT };
                    if (seconds as i32) < 0 || nanoseconds >= 1_000_000_000 {
                        return EINVAL;
                    }
                    deadline = Some(futex_deadline(seconds as u64, nanoseconds as u64, op & 127 == 9, op & 256 != 0));
                }
                self.futex_wait_as(address, value as u32 as u64, deadline, op & 128 == 0)
            }
            1 | 10 if value as u32 as i32 >= 0 => self.futex_wake_as(address, value.min(1 << 20), op & 128 == 0),
            1 | 10 => EINVAL,
            3 | 4 => {
                let (count, more, target) = (value as u32 as u64, a[3] as u32 as u64, BASE + a[4]);
                let expected = (op & 127 == 4).then_some(a[5] as u32);
                self.futex_requeue(address, count, more, target, expected, op & 128 == 0)
            }
            _ => ENOSYS,
        }
    }
}

/// Little endian 32 bit words of a structure.
fn words<const N: usize, const W: usize>(bytes: [u8; N]) -> [u32; W] {
    core::array::from_fn(|i| u32::from_le_bytes([bytes[i * 4], bytes[i * 4 + 1], bytes[i * 4 + 2], bytes[i * 4 + 3]]))
}
