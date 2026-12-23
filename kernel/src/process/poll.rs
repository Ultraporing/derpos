//! poll, ppoll, select and pselect6. Event devices are ready when a record waits, a pipe when it holds bytes (or
//! has lost its other end), the terminal when input waits (and always for writing), files always. All sizes are capped and every pointer checked first.

use super::*;

const POLLIN: i16 = 1;
const POLLOUT: i16 = 4;
const POLLERR: i16 = 8;
const POLLHUP: i16 = 0x10;
const POLLNVAL: i16 = 0x20;
/// The most entries of one poll call.
const POLL_LIMIT: u64 = 256;
/// The most descriptors of one select call (`FD_SETSIZE`).
const SELECT_LIMIT: u64 = 1024;
/// The longest wait: an hour, as with `nanosleep`.
const LONGEST: u64 = 3600;

impl Process {
    /// Which of `events` are true for `descriptor`, plus the conditions that are always reported.
    pub(super) fn readiness(&mut self, descriptor: i32, events: i16) -> i16 {
        if descriptor < 0 {
            return 0; // such an entry is skipped
        }
        let descriptor = descriptor as u64;
        if descriptor >= 3 && self.file(descriptor).is_none() {
            return POLLNVAL;
        }
        if descriptor < 3 && self.stdio[descriptor as usize].is_none() {
            // the terminal: readable once a line or a key waits
            let shared = &self.shared;
            let readable = !shared.input.lock().is_empty()
                || shared.input_end.load(Ordering::Acquire)
                || shared.tty_nowait.load(Ordering::Acquire);
            return events & (if readable { POLLIN | POLLOUT } else { POLLOUT });
        }
        if let Some((which, _)) = self.device(descriptor) {
            return if self.shared.events.waiting(which) { events & 0x41 } else { 0 };
        }
        if let Some(fds::Special::Signal(s)) = self.special_of(descriptor) {
            return if self.signals_waiting(s.mask()) != 0 { events & POLLIN } else { 0 };
        }
        if let Some(special) = self.file(descriptor).and_then(|f| f.special.as_ref()) {
            return special.ready(events);
        }
        match self.file(descriptor).and_then(|f| f.pipe.as_ref()) {
            Some(end) if end.write => {
                if end.pipe.readers.load(Ordering::Acquire) == 0 {
                    POLLERR
                } else {
                    events & POLLOUT
                }
            }
            Some(end) => {
                let waiting = !end.pipe.bytes.lock().is_empty();
                let hangup = if end.pipe.writers.load(Ordering::Acquire) == 0 { POLLHUP } else { 0 };
                // an end of a socket can write too
                let writable = if end.out.is_some() { events & POLLOUT } else { 0 };
                (if waiting { events & POLLIN } else { 0 }) | writable | hangup
            }
            None => events & (POLLIN | POLLOUT),
        }
    }

    /// Repeats `check` until it returns something but 0: the number ready, or an error. 0 at the deadline;
    /// `immediate` makes the first answer final. A signal ends the wait with EINTR.
    pub(super) fn block_until(
        &mut self,
        immediate: bool,
        deadline: Option<u64>,
        mut check: impl FnMut(&mut Process) -> i64,
    ) -> i64 {
        loop {
            let found = check(self);
            if found != 0 || immediate || deadline.is_some_and(|d| cpu::ticks() >= d) {
                return found;
            }
            if self.interrupted() {
                return EINTR;
            }
            self.sleep_unlocked(key(&*self.shared.events));
        }
    }

    /// A time in seconds and a fraction (`nanoseconds` of a second, or microseconds if `micro`) read from user
    /// memory, as an end point. `Ok(None)` for a null pointer (no limit); `Ok(Some(None))` for zero (do not wait).
    fn deadline_at(&mut self, address: u64, micro: bool) -> Result<Option<Option<u64>>, i64> {
        if address == 0 {
            return Ok(None);
        }
        let Some(raw) = self.take::<16>(address) else { return Err(EFAULT) };
        let seconds = i64::from_le_bytes(raw[..8].try_into().unwrap());
        let fraction = i64::from_le_bytes(raw[8..].try_into().unwrap());
        if seconds < 0 || fraction < 0 || fraction >= if micro { 1_000_000 } else { 1_000_000_000 } {
            return Err(EINVAL);
        }
        let nanoseconds = fraction as u64 * if micro { 1000 } else { 1 };
        let ticks = (seconds as u64).min(LONGEST) * cpu::TIMER_HZ + nanoseconds.div_ceil(1_000_000_000 / cpu::TIMER_HZ);
        Ok(Some((ticks > 0).then(|| cpu::ticks() + ticks)))
    }

    /// poll (milliseconds, negative: no limit) and ppoll (`timespec`, the signal mask is accepted and not used).
    pub(super) fn poll(&mut self, entries: u64, count: u64, wait: u64, ppoll: bool, mask: u64, mask_size: u64) -> i64 {
        if count > POLL_LIMIT {
            return EINVAL;
        }
        let (never, deadline) = if ppoll {
            if mask != 0 && (mask_size != 8 || !self.accessible(mask, 8, false)) {
                return if mask_size != 8 { EINVAL } else { EFAULT };
            }
            match self.deadline_at(wait, false) {
                Ok(None) => (false, None),
                Ok(Some(d)) => (d.is_none(), d),
                Err(e) => return e,
            }
        } else {
            let ms = wait as i32;
            let ticks = (ms.max(0) as u64 * cpu::TIMER_HZ).div_ceil(1000);
            (ms == 0, (ms > 0).then(|| cpu::ticks() + ticks))
        };
        if !self.accessible(entries, count * 8, true) {
            return EFAULT;
        }
        self.block_until(never, deadline, |p| {
            if !p.accessible(entries, count * 8, true) {
                return EFAULT;
            }
            let mut ready = 0;
            for i in 0..count {
                let entry = (entries + i * 8) as *mut u8;
                // SAFETY: the `count` entries of 8 bytes were checked to be mapped and writable above.
                let (descriptor, events) =
                    unsafe { ((entry as *const i32).read_unaligned(), (entry.add(4) as *const i16).read_unaligned()) };
                let revents = p.readiness(descriptor, events);
                // SAFETY: as above.
                unsafe { (entry.add(6) as *mut i16).write_unaligned(revents) }
                ready += (revents != 0) as i64;
            }
            ready
        })
    }

    /// select and pselect6: three bit sets of up to 1024 descriptors; the sets say which are ready afterwards.
    pub(super) fn select(&mut self, n: u64, sets: [u64; 3], timeout: u64, micro: bool, mask: u64) -> i64 {
        if n > SELECT_LIMIT {
            return EINVAL;
        }
        if mask != 0 && !self.accessible(mask, 8, false) {
            return EFAULT;
        }
        let deadline = match self.deadline_at(timeout, micro) {
            Ok(None) => (false, None),
            Ok(Some(d)) => (d.is_none(), d),
            Err(e) => return e,
        };
        let bytes = n.div_ceil(64) * 8;
        let mut wanted = [[0u64; 16]; 3];
        for (set, want) in sets.iter().zip(wanted.iter_mut()) {
            if *set == 0 {
                continue;
            }
            if !self.accessible(*set, bytes, true) {
                return EFAULT;
            }
            for (i, word) in want.iter_mut().enumerate().take(bytes as usize / 8) {
                // SAFETY: the set was checked to be readable for `bytes` bytes.
                *word = unsafe { ((*set + i as u64 * 8) as *const u64).read_unaligned() };
            }
        }
        let mut found = wanted;
        let ready = self.block_until(deadline.0, deadline.1, |p| {
            let mut count = 0;
            for fd in 0..n as usize {
                let bit = 1u64 << (fd % 64);
                for (kind, events) in [(0, POLLIN), (1, POLLOUT)] {
                    if wanted[kind][fd / 64] & bit == 0 {
                        continue;
                    }
                    let got = p.readiness(fd as i32, events);
                    if got & POLLNVAL != 0 {
                        return EBADF;
                    }
                    // hangups and errors make a descriptor "ready" so that the program notices them
                    let ok = got & (events | POLLHUP | POLLERR) != 0;
                    found[kind][fd / 64] = (found[kind][fd / 64] & !bit) | if ok { bit } else { 0 };
                    count += ok as i64;
                }
                if wanted[2][fd / 64] & bit != 0 && p.readiness(fd as i32, 0) & POLLNVAL != 0 {
                    return EBADF;
                }
            }
            found[2] = [0; 16]; // no exceptional conditions
            count
        });
        if ready < 0 {
            return ready;
        }
        for (set, out) in sets.iter().zip(found.iter()) {
            if *set != 0 {
                let mut raw = [0u8; 128];
                for (i, word) in out.iter().enumerate() {
                    raw[i * 8..i * 8 + 8].copy_from_slice(&word.to_le_bytes());
                }
                if self.put(*set, &raw[..bytes as usize]) != 0 {
                    return EFAULT;
                }
            }
        }
        ready
    }
}
