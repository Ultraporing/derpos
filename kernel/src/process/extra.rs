//! More Linux system calls: resource limits, process groups, `prctl`, the signal stack, `readlink`, `faccessat`,
//! `pwrite64`, `mremap` and a few that only have to report a plain answer. Every pointer is checked before use and
//! nothing but the answer is written back: a program gets no byte of kernel memory.

use super::*;

const INFINITY: u64 = u64::MAX;
const ESPIPE: i64 = -29;
const EPERM: i64 = -1;
const SS_ONSTACK: u32 = 1;
const SS_DISABLE: u32 = 2;
const SS_AUTODISARM: u32 = 0x8000_0000;
/// The smallest stack a signal handler may be given (`MINSIGSTKSZ`).
const MIN_SIGNAL_STACK: u64 = 2048;
/// `SA_ONSTACK`: run the handler on the signal stack.
pub(super) const SA_ONSTACK: u64 = 0x0800_0000;
/// The name of a program (`prctl` PR_GET_NAME) as long as it has not set its own.
pub(super) const DEFAULT_NAME: [u8; 16] = *b"program\0\0\0\0\0\0\0\0\0";

impl Process {
    /// Writes `bytes` to user memory, or says why not.
    pub(super) fn put(&mut self, address: u64, bytes: &[u8]) -> i64 {
        if !self.accessible(address, bytes.len() as u64, true) {
            return EFAULT;
        }
        // SAFETY: the range was checked to be mapped and writable; `bytes` is kernel memory of that length.
        unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), address as *mut u8, bytes.len()) }
        0
    }

    /// Reads `N` bytes from user memory.
    pub(super) fn take<const N: usize>(&mut self, address: u64) -> Option<[u8; N]> {
        if !self.accessible(address, N as u64, false) {
            return None;
        }
        // SAFETY: checked above.
        Some(unsafe { (address as *const [u8; N]).read_unaligned() })
    }

    /// Soft and hard limit of a resource. Nothing is enforced beyond what the kernel has anyway.
    fn limit(resource: u64) -> Option<[u64; 2]> {
        Some(match resource {
            3 => [8 << 20, INFINITY],                    // RLIMIT_STACK
            4 => [0, 0],                                 // RLIMIT_CORE: no core files
            7 => [OPEN_LIMIT as u64, OPEN_LIMIT as u64], // RLIMIT_NOFILE
            0..=15 => [INFINITY, INFINITY],              // everything else the Linux list names
            _ => return None,
        })
    }

    /// Does `pid` (0 or negative: the caller) name this process?
    fn is_self(&self, pid: u64) -> bool {
        pid == 0 || pid == self.id as u64
    }

    /// Tries the calls that are not in the main table. `ENOSYS` if the number is not one of them.
    pub(super) fn extra_syscall(&mut self, number: u64, a: u64, b: u64, c: u64, d: u64, rsp: u64) -> i64 {
        match number {
            131 => self.sigaltstack(a, b, rsp),
            // getrlimit, setrlimit, prlimit64
            97 => match Process::limit(a) {
                Some(limit) => self.put(b, &[limit[0].to_le_bytes(), limit[1].to_le_bytes()].concat()),
                None => EINVAL,
            },
            160 => match (Process::limit(a), self.take::<16>(b)) {
                (None, _) => EINVAL,
                (_, None) => EFAULT,
                (_, Some(v))
                    if u64::from_le_bytes(v[..8].try_into().unwrap())
                        > u64::from_le_bytes(v[8..].try_into().unwrap()) =>
                {
                    EINVAL
                }
                _ => 0, // accepted; the limits above stay as they are
            },
            302 => {
                let Some(limit) = Process::limit(b) else { return EINVAL };
                if !self.is_self(a) {
                    return EPERM;
                }
                if d != 0 && self.put(d, &[limit[0].to_le_bytes(), limit[1].to_le_bytes()].concat()) != 0 {
                    return EFAULT;
                }
                match (c != 0).then(|| self.take::<16>(c)) {
                    Some(None) => EFAULT,
                    Some(Some(v))
                        if u64::from_le_bytes(v[..8].try_into().unwrap())
                            > u64::from_le_bytes(v[8..].try_into().unwrap()) =>
                    {
                        EINVAL
                    }
                    _ => 0,
                }
            }
            // getrusage: RUSAGE_SELF 0, RUSAGE_THREAD 1, RUSAGE_CHILDREN -1; no time is accounted
            98 if a <= 1 || a == INFINITY => self.put(b, &[0u8; 144]),
            98 => EINVAL,
            // times: clock ticks (100 a second) since start; the process times are not accounted
            100 => {
                if a != 0 && self.put(a, &[0u8; 32]) != 0 {
                    return EFAULT;
                }
                (cpu::ticks() * 100 / cpu::TIMER_HZ) as i64
            }
            // clock_getres: the resolution is one timer tick
            229 if a <= 7 => {
                if b == 0 {
                    return 0;
                }
                self.put(b, &[0u64.to_le_bytes(), (1_000_000_000 / cpu::TIMER_HZ).to_le_bytes()].concat())
            }
            229 => EINVAL,
            157 => self.prctl(a, b),
            // process groups and sessions: one group and one session per process
            109 => {
                if self.is_self(a) && self.is_self(b) {
                    0
                } else {
                    ESRCH
                }
            }
            111 | 112 => self.id as i64,
            121 | 124 => {
                if self.is_self(a) {
                    self.id as i64
                } else {
                    ESRCH
                }
            }
            // no supplementary groups
            115 if (a as i32) >= 0 => 0,
            115 => EINVAL,
            116 => 0,
            140 => 20, // getpriority: nice 0
            // flock: one program, so there is nobody to lock against
            73 => {
                if a <= 2 || self.file(a).is_some() {
                    0
                } else {
                    EBADF
                }
            }
            141 | 203 | 221 => 0, // setpriority, sched_setaffinity, fadvise64: nothing to do for one program
            26 if a % PAGE == 0 => 0, // msync: pages are never backed by a file that changes
            26 => EINVAL,
            127 if b == 8 => {
                let directed = self.own.targets.of(task::current_tid());
                let pending = (self.own.pending.load(Ordering::Acquire) | directed) & task::blocked_signals();
                self.put(a, &pending.to_le_bytes())
            }
            127 => EINVAL,
            89 => self.readlink(a),
            267 if a as i32 == -100 => self.readlink(b),
            // faccessat and faccessat2 relative to the current directory
            269 | 439 if a as i32 == -100 => self.exists(b),
            18 => self.pwrite(a, b, c, d),
            25 => self.mremap(a, b, c, d),
            _ => ENOSYS,
        }
    }

    /// rt_sigaltstack: the stack that handlers marked `SA_ONSTACK` run on.
    fn sigaltstack(&mut self, new: u64, old: u64, rsp: u64) -> i64 {
        let request = if new == 0 {
            None
        } else {
            let Some(v) = self.take::<24>(new) else { return EFAULT };
            let sp = u64::from_le_bytes(v[..8].try_into().unwrap());
            let flags = u32::from_le_bytes(v[8..12].try_into().unwrap());
            Some((sp, flags, u64::from_le_bytes(v[16..].try_into().unwrap())))
        };
        let (change, (sp, flags, size)) = match self.signal_stack_change(request, rsp) {
            Ok(v) => v,
            Err(e) => return e,
        };
        let mut out = [0u8; 24];
        out[..8].copy_from_slice(&sp.to_le_bytes());
        out[8..12].copy_from_slice(&flags.to_le_bytes());
        out[16..].copy_from_slice(&size.to_le_bytes());
        if old != 0 && self.put(old, &out) != 0 {
            return EFAULT;
        }
        if let Some(change) = change {
            self.signal_stack = change;
        }
        0
    }

    /// What `sigaltstack` does, for both widths. `request` is the new stack (pointer, flags, size), `rsp` the
    /// program's stack pointer. Gives the change to make (if any) and what was set before.
    #[allow(clippy::type_complexity)]
    pub(super) fn signal_stack_change(
        &self,
        request: Option<(u64, u32, u64)>,
        rsp: u64,
    ) -> Result<(Option<Option<(u64, u64)>>, (u64, u32, u64)), i64> {
        let on = self.signal_stack.is_some_and(|(sp, size)| rsp > sp && rsp <= sp.saturating_add(size));
        let old = match self.signal_stack {
            Some((sp, size)) => (sp, if on { SS_ONSTACK } else { 0 }, size),
            None => (0, SS_DISABLE, 0),
        };
        let Some((sp, flags, size)) = request else { return Ok((None, old)) };
        if on {
            return Err(EPERM); // not while running on it
        }
        if flags & !(SS_DISABLE | SS_AUTODISARM) != 0 {
            return Err(EINVAL);
        }
        let change = if flags & SS_DISABLE != 0 {
            None
        } else if size < MIN_SIGNAL_STACK {
            return Err(ENOMEM);
        } else if sp.checked_add(size).is_none() {
            return Err(EINVAL);
        } else {
            Some((sp, size))
        };
        Ok((Some(change), old))
    }

    /// Where a handler starts: the top of the signal stack if the handler asked for it and the thread is not on it.
    pub(super) fn handler_stack(&self, rsp: u64, flags: u64) -> u64 {
        match self.signal_stack {
            Some((sp, size)) if flags & SA_ONSTACK != 0 && !(rsp > sp && rsp <= sp.saturating_add(size)) => {
                sp.saturating_add(size)
            }
            _ => rsp,
        }
    }

    fn prctl(&mut self, option: u64, arg: u64) -> i64 {
        match option {
            1 if arg <= 64 => 0, // PR_SET_PDEATHSIG
            2 => self.put(arg, &0i32.to_le_bytes()),
            3 => 1,             // PR_GET_DUMPABLE
            4 if arg <= 1 => 0, // PR_SET_DUMPABLE
            15 => {
                // PR_SET_NAME: up to 15 bytes of a string
                let mut name = [0u8; 16];
                for i in 0..15 {
                    let Some(physical) = arg.checked_add(i).and_then(|at| self.translate(at, false)) else {
                        return EFAULT;
                    };
                    // SAFETY: translate gave the address of a byte the program may read.
                    match unsafe { *(physical as *const u8) } {
                        0 => break,
                        byte => name[i as usize] = byte,
                    }
                }
                self.name = name;
                0
            }
            16 => {
                let name = self.name;
                self.put(arg, &name)
            }
            29 => 0,             // PR_SET_TIMERSLACK
            30 => 50_000,        // PR_GET_TIMERSLACK
            38 if arg == 1 => 0, // PR_SET_NO_NEW_PRIVS
            39 => 1,             // PR_GET_NO_NEW_PRIVS: nothing here ever gains privileges
            _ => EINVAL,
        }
    }

    /// readlink: no file here is a symbolic link the program can follow, so an existing path is "not a link".
    fn readlink(&mut self, path: u64) -> i64 {
        match self.path(path).map(|p| self.lookup(&p)) {
            Some(Ok(_)) => EINVAL,
            Some(Err(e)) => e,
            None => EFAULT,
        }
    }

    /// pwrite64: writes at an offset and leaves the position where it was.
    fn pwrite(&mut self, descriptor: u64, address: u64, length: u64, offset: u64) -> i64 {
        let Some(file) = self.file(descriptor) else { return if descriptor < 3 { ESPIPE } else { EBADF } };
        if file.pipe.is_some() {
            return ESPIPE;
        }
        if file.dir || !file.writing {
            return EBADF;
        }
        let before = file.at();
        let moved = self.seek(descriptor, offset, 0);
        if moved < 0 {
            return moved;
        }
        let written = self.write(descriptor, address, length);
        if let Some(file) = self.file(descriptor) {
            file.set_at(before);
        }
        written
    }

    /// mremap: shrinking keeps the address; growing moves the contents to a new mapping (`MREMAP_MAYMOVE`).
    /// The old mapping stays, as `munmap` does not release pages in this kernel.
    fn mremap(&mut self, old: u64, old_length: u64, new_length: u64, flags: u64) -> i64 {
        if old % PAGE != 0 || old_length == 0 || new_length == 0 || flags & !1 != 0 {
            return EINVAL;
        }
        if !self.accessible(old, old_length, false) {
            return EFAULT;
        }
        if new_length <= old_length {
            return old as i64;
        }
        if flags & 1 == 0 {
            return ENOMEM;
        }
        let start = self.mmap(0, new_length, 3, 0x22, u64::MAX, 0);
        if start < 0 {
            return start;
        }
        // SAFETY: `accessible` checked the old range; the new pages are other pages, so the slices do not overlap.
        let data = unsafe { core::slice::from_raw_parts(old as *const u8, old_length as usize) };
        if self.copy_in(start as u64, data, true, false).is_err() {
            return ENOMEM;
        }
        start
    }
}
