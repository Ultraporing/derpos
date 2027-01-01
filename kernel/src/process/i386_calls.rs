//! The calls of 32 bit programs whose structures or 64 bit numbers differ from the 64 bit ones: they are done here with
//! the 32 bit layout, never by letting the 64 bit call write its larger structure into the program.

use super::*;

const EOVERFLOW: i64 = -75;
const AT_EMPTY_PATH: u64 = 0x1000;
const AT_SYMLINK_NOFOLLOW: u64 = 0x100;

/// Handles the i386 `number` if it is one of these. `a` holds the six arguments as the program gave them (32 bit
/// values; pointers are not yet moved to where the kernel sees them). Interrupts are off on entry and on return.
pub(super) fn translated(number: u32, a: [u64; 6]) -> Option<i64> {
    if super::i386_sock::covers(number) {
        return super::i386_sock::translated(number, a);
    }
    if !matches!(
        number,
        13 | 78 | 104 | 105 | 265 | 162 | 19 | 93 | 140 | 180 | 194 | 195 | 196 | 197 | 300 | 309 | 324 | 325 | 326
    ) {
        return None; // not ours: no interrupt window for the calls that go on to the general path
    }
    let process = current()?;
    let at = |value: u64| if value == 0 { 0 } else { BASE + value }; // a null pointer stays null
    cpu::sti();
    let result = match number {
        // time, gettimeofday, clock_gettime, nanosleep: no lock, they touch nothing of the process
        13 => process.time32(at(a[0])),
        78 => process.timeofday32(at(a[0])),
        265 => process.clock32(a[0], at(a[1])),
        162 => process.sleep32(at(a[0]), at(a[1])),
        _ => {
            // SAFETY: the process outlives the call (`run` waits for its threads), as in `syscall`
            let own: &Own = unsafe { &*Arc::as_ptr(&process.own) };
            own.lock();
            let result = process.files32(number, a);
            own.unlock();
            result
        }
    };
    cpu::cli();
    Some(result)
}

impl Process {
    fn time32(&mut self, address: u64) -> i64 {
        let seconds = crate::clock::unix_time();
        if address != 0 && self.put(address, &(seconds as u32).to_le_bytes()) != 0 {
            return EFAULT;
        }
        seconds.min(i32::MAX as u64) as i64
    }

    fn timeofday32(&mut self, address: u64) -> i64 {
        // the second argument (a time zone) is not kept: nothing is written there
        if address == 0 {
            return 0;
        }
        let seconds = crate::clock::unix_time() as u32;
        self.put(address, &[seconds.to_le_bytes(), 0u32.to_le_bytes()].concat())
    }

    fn clock32(&mut self, clock: u64, address: u64) -> i64 {
        if clock > 7 {
            return EINVAL;
        }
        let ticks = cpu::ticks();
        let nanoseconds = (ticks % cpu::TIMER_HZ * (1_000_000_000 / cpu::TIMER_HZ)) as u32;
        let seconds = if clock == 0 || clock == 5 { crate::clock::unix_time() } else { ticks / cpu::TIMER_HZ };
        self.put(address, &[(seconds as u32).to_le_bytes(), nanoseconds.to_le_bytes()].concat())
    }

    /// nanosleep with two 32 bit fields; ends early (EINTR) on a signal.
    fn sleep32(&mut self, address: u64, remaining: u64) -> i64 {
        let Some(request) = self.take::<8>(address) else { return EFAULT };
        let seconds = u32::from_le_bytes([request[0], request[1], request[2], request[3]]) as u64;
        let nanoseconds = u32::from_le_bytes([request[4], request[5], request[6], request[7]]) as u64;
        if nanoseconds >= 1_000_000_000 {
            return EINVAL;
        }
        let Err((whole, part)) = self.nap(seconds, nanoseconds) else { return 0 };
        if remaining != 0 {
            let left = [whole as u32, part as u32].map(u32::to_le_bytes);
            if self.put(remaining, left.as_flattened()) != 0 {
                return EFAULT;
            }
        }
        EINTR
    }

    /// The calls that work on files; the caller holds the process lock.
    fn files32(&mut self, number: u32, a: [u64; 6]) -> i64 {
        let wide = |low: u64, high: u64| high << 32 | low;
        let at = |value: u64| if value == 0 { 0 } else { BASE + value };
        match number {
            // setitimer and getitimer with 32 bit times
            104 => self.itimer(a[0], Some(at(a[1])), at(a[2]), false),
            105 => self.itimer(a[0], None, at(a[1]), false),
            // lseek: the offset is signed, and so is what comes back
            19 => narrow(self.seek(a[0], a[1] as u32 as i32 as i64 as u64, a[2])),
            // _llseek(fd, high, low, result, whence)
            140 => {
                let position = self.seek(a[0], wide(a[2], a[1]), a[4]);
                if position < 0 { position } else { self.put(at(a[3]), &position.to_le_bytes()) }
            }
            // pread64(fd, buffer, count, low, high)
            180 => self.pread(a[0], at(a[1]), a[2], wide(a[3], a[4])),
            93 => self.truncate(a[0], a[1]),
            194 => self.truncate(a[0], wide(a[1], a[2])),
            // stat64, lstat64, fstat64, fstatat64
            195 | 196 => {
                let info = self.path(at(a[0])).ok_or(EFAULT).and_then(|p| self.path_info_of(p, number == 195));
                self.stat32(info, at(a[1]))
            }
            197 => {
                let info = self.fd_info(a[0]);
                self.stat32(info, at(a[1]))
            }
            300 if a[3] & !(AT_EMPTY_PATH | AT_SYMLINK_NOFOLLOW) == 0 => {
                let info = self.info_at(a[0], at(a[1]), a[3]);
                self.stat32(info, at(a[2]))
            }
            300 => EINVAL,
            // ppoll with a 32 bit timespec (what musl uses while the time fits); the signal mask is not used
            309 => self.ppoll32(at(a[0]), a[1], at(a[2])),
            // fallocate(fd, mode, offset, length), each 64 bit number in two registers
            324 => self.fallocate(a[0], a[1], wide(a[2], a[3]), wide(a[4], a[5])),
            // timerfd_settime and timerfd_gettime with 32 bit times (what musl uses)
            325 => self.settime32(a[0], a[1], at(a[2]), at(a[3])),
            326 => match self.timer_left(a[0]) {
                Ok(spec) => self.put_spec32(at(a[1]), spec),
                Err(e) => e,
            },
            _ => ENOSYS,
        }
    }

    fn ppoll32(&mut self, entries: u64, count: u64, timeout: u64) -> i64 {
        let mut milliseconds = u64::MAX; // -1: no limit
        if timeout != 0 {
            let Some(spec) = self.take::<8>(timeout) else { return EFAULT };
            let seconds = i32::from_le_bytes([spec[0], spec[1], spec[2], spec[3]]);
            let nanoseconds = i32::from_le_bytes([spec[4], spec[5], spec[6], spec[7]]);
            if seconds < 0 || !(0..1_000_000_000).contains(&nanoseconds) {
                return EINVAL;
            }
            milliseconds = (seconds.min(3600) as u64) * 1000 + (nanoseconds as u64).div_ceil(1_000_000);
        }
        self.poll(entries, count, milliseconds, false, 0, 0)
    }

    /// `struct itimerspec` of i386: four signed 32 bit words.
    fn settime32(&mut self, descriptor: u64, flags: u64, new: u64, old: u64) -> i64 {
        let Some(spec) = self.take::<16>(new) else { return EFAULT };
        let words = core::array::from_fn(|i| {
            i32::from_le_bytes([spec[i * 4], spec[i * 4 + 1], spec[i * 4 + 2], spec[i * 4 + 3]]) as i64
        });
        match self.arm_timer(descriptor, flags, words) {
            Ok(before) if old != 0 => self.put_spec32(old, before),
            Ok(_) => 0,
            Err(e) => e,
        }
    }

    fn put_spec32(&mut self, address: u64, spec: [i64; 4]) -> i64 {
        self.put(address, &spec.map(|w| (w.min(i32::MAX as i64) as i32).to_le_bytes()).concat())
    }

    /// `struct stat64` of i386 (96 bytes): type, size and inode are kept, owner and times are not.
    fn stat32(&mut self, info: Result<(u32, u64, u64), i64>, buffer: u64) -> i64 {
        let (mode, size, inode) = match info {
            Ok(v) => v,
            Err(e) => return e,
        };
        let mut stat = [0u8; 96];
        stat[12..16].copy_from_slice(&(inode as u32).to_le_bytes());
        stat[88..96].copy_from_slice(&inode.to_le_bytes());
        stat[16..20].copy_from_slice(&mode.to_le_bytes());
        stat[20..24].copy_from_slice(&1u32.to_le_bytes()); // one link
        stat[44..52].copy_from_slice(&size.to_le_bytes());
        stat[52..56].copy_from_slice(&4096u32.to_le_bytes());
        stat[56..64].copy_from_slice(&size.div_ceil(512).to_le_bytes());
        self.put(buffer, &stat)
    }
}

/// A result that has to fit a signed 32 bit value.
fn narrow(result: i64) -> i64 {
    if result > i32::MAX as i64 { EOVERFLOW } else { result }
}
