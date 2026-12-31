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
        usercopy::write_slice(address, bytes);
        0
    }

    /// Reads `N` bytes from user memory.
    pub(super) fn take<const N: usize>(&mut self, address: u64) -> Option<[u8; N]> {
        if !self.accessible(address, N as u64, false) {
            return None;
        }
        Some(usercopy::read(address))
    }

    /// Soft and hard limit of a resource. Nothing is enforced beyond what the kernel has anyway.
    fn limit(resource: u64) -> Option<[u64; 2]> {
        Some(match resource {
            3 => [8 << 20, INFINITY],                                                      // RLIMIT_STACK
            4 => [0, 0],                                                                   // RLIMIT_CORE: no core files
            7 => [crate::limits::open_files() as u64, crate::limits::open_files() as u64], // RLIMIT_NOFILE
            0..=15 => [INFINITY, INFINITY], // everything else the Linux list names
            _ => return None,
        })
    }

    /// Does `pid` (0 or negative: the caller) name this process?
    fn is_self(&self, pid: u64) -> bool {
        pid == 0 || pid == self.id as u64
    }

    /// 0 (or -1, "unchanged") names root; anything else is refused rather than pretended.
    fn stays_root(ids: &[u64]) -> i64 {
        if ids.iter().all(|&id| id as u32 == 0 || id as u32 == u32::MAX) { 0 } else { EPERM }
    }

    /// The words of the capability data that belongs to the header at `header`: None if its version is not known.
    fn capability_words(&mut self, header: u64) -> Result<Option<usize>, i64> {
        let version = u32::from_le_bytes(self.take::<4>(header).ok_or(EFAULT)?);
        match version {
            0x1998_0330 => Ok(Some(3)),
            0x2007_1026 | 0x2008_0522 => Ok(Some(6)),
            // the answer names the version to use
            _ if self.put(header, &0x2008_0522u32.to_le_bytes()) != 0 => Err(EFAULT),
            _ => Ok(None),
        }
    }

    /// Root has every capability (effective and permitted), none is inherited.
    fn capget(&mut self, header: u64, data: u64) -> i64 {
        let words = match self.capability_words(header) {
            Ok(Some(words)) => words,
            Ok(None) => return if data == 0 { 0 } else { EINVAL },
            Err(e) => return e,
        };
        if data == 0 {
            return 0;
        }
        // (effective, permitted, inheritable) of the low and then the high 32 capabilities (41 are known)
        let all = [u32::MAX, u32::MAX, 0, 0x1FF, 0x1FF, 0];
        self.put(data, &all.map(u32::to_le_bytes).as_flattened()[..words * 4])
    }

    /// Accepted and not kept: nothing here is guarded by a capability.
    fn capset(&mut self, header: u64, data: u64) -> i64 {
        match self.capability_words(header) {
            Ok(Some(words)) if self.accessible(data, words as u64 * 4, false) => 0,
            Ok(Some(_)) => EFAULT,
            Ok(None) => EINVAL,
            Err(e) => e,
        }
    }

    /// Tries the calls that are not in the main table. `ENOSYS` if the number is not one of them.
    pub(super) fn extra_syscall(&mut self, number: u64, [a, b, c, d, _]: [u64; 5], rsp: u64) -> i64 {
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
            // personality: nothing is loaded at random addresses, so ADDR_NO_RANDOMIZE (debuggers ask for it) holds
            // whatever is set; the execution domain is Linux's (0)
            135 => 0x4_0000,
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
            // setuid, setgid, setreuid, setregid, setresuid, setresgid: programs that drop privileges ask for the ids
            // they have, which is root's. No other id is there to change to.
            105 | 106 if a as u32 == u32::MAX => EINVAL, // -1 is "unchanged" only where there are two ids
            105 | 106 => Self::stays_root(&[a]),
            113 | 114 => Self::stays_root(&[a, b]),
            117 | 119 => Self::stays_root(&[a, b, c]),
            // capget, capset (ping programs stop without them)
            125 => self.capget(a, b),
            126 => self.capset(a, b),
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
            89 => self.readlink(a, b, c),
            267 if a as i32 == -100 => self.readlink(b, c, d),
            // faccessat and faccessat2
            269 | 439 => self.access_at(a, b, c),
            // time
            201 => {
                let now = crate::clock::unix_time();
                if a != 0 && self.put(a, &now.to_le_bytes()) != 0 { EFAULT } else { now as i64 }
            }
            // getresuid, getresgid: everything runs as root
            118 | 120 => {
                if [a, b, c].into_iter().all(|at| self.put(at, &0u32.to_le_bytes()) == 0) {
                    0
                } else {
                    EFAULT
                }
            }
            // extended attributes: the volumes here keep none
            191..=199 => -95,
            18 => self.pwrite(a, b, c, d),
            285 => self.fallocate(a, b, c, d),
            319 => self.memfd_create(a, b),
            // getitimer, alarm, setitimer (alarm.rs)
            36 => self.itimer(a, None, b, true),
            37 => self.alarm(a),
            38 => self.itimer(a, Some(b), c, true),
            25 => self.mremap(a, b, c, d),
            super::native::REPORT => self.report_check(a, b, c),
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
        } else if size < MIN_SIGNAL_STACK || too_small_for_state(size) {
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
            3 => i64::from(!self.own.undumpable.load(Ordering::Acquire)), // PR_GET_DUMPABLE
            // PR_SET_DUMPABLE: an undumpable program cannot be attached to
            4 if arg <= 1 => {
                self.own.undumpable.store(arg == 0, Ordering::Release);
                0
            }
            // PR_SET_PTRACER: one more process (or any of the run) that may attach
            0x5961_6D61 => {
                let id = if arg == u64::MAX { u32::MAX } else { arg as u32 };
                self.own.ptracer.store(id, Ordering::Release);
                0
            }
            15 => {
                // PR_SET_NAME: up to 15 bytes of a string
                let mut name = [0u8; 16];
                for i in 0..15 {
                    let Some(byte_at) = arg.checked_add(i).and_then(|at| self.translate(at, false)) else {
                        return EFAULT;
                    };
                    // SAFETY: translate gave the address of a byte the program may read.
                    match unsafe { *(byte_at as *const u8) } {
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

    /// pwrite64: writes at an offset and leaves the position where it was.
    fn pwrite(&mut self, descriptor: u64, address: u64, length: u64, offset: u64) -> i64 {
        if let Some(fds::Special::Mem(mem)) = self.special_of(descriptor) {
            return self.mem_io(&mem, address, length, Some(offset), true);
        }
        if let Some(file) = self.memfd_of(descriptor) {
            return if offset > i64::MAX as u64 { EINVAL } else { self.memfd_write(&file, address, length, offset) };
        }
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
}

/// A program that asked for optional state needs a signal stack that holds it.
fn too_small_for_state(size: u64) -> bool {
    let permitted = task::permitted_state();
    permitted & crate::cpu::features::dynamic_mask() != 0 && size < super::archstate::signal_frame_size(permitted)
}
