//! signalfd: the signals that wait for the reading thread, read as records instead of being delivered. A program
//! blocks them first; what it does not block is still delivered as usual.

use super::*;

const O_NONBLOCK: u64 = 0o4000;
const O_CLOEXEC: u64 = 0o2000000;
/// `struct signalfd_siginfo`; only the signal number is filled in.
const RECORD: u64 = 128;

pub(super) struct SignalFd {
    mask: AtomicU64, // bit n-1 is signal n
    pub(super) nonblock: AtomicBool,
}

impl SignalFd {
    pub(super) fn mask(&self) -> u64 {
        self.mask.load(Ordering::Acquire)
    }
}

impl Process {
    /// signalfd and signalfd4: -1 makes a new descriptor, else the mask of the one given is replaced.
    pub(super) fn signalfd(&mut self, descriptor: u64, mask: u64, size: u64, flags: u64) -> i64 {
        if size != 8 || flags & !(O_NONBLOCK | O_CLOEXEC) != 0 {
            return EINVAL;
        }
        let Some(raw) = self.take::<8>(mask) else { return EFAULT };
        let mask = u64::from_le_bytes(raw) & !UNCATCHABLE;
        if descriptor as i32 != -1 {
            return match self.special_of(descriptor) {
                Some(fds::Special::Signal(s)) => {
                    s.mask.store(mask, Ordering::Release);
                    descriptor as i64
                }
                _ if self.file(descriptor).is_some() => EINVAL,
                _ => EBADF,
            };
        }
        let new = SignalFd { mask: AtomicU64::new(mask), nonblock: AtomicBool::new(flags & O_NONBLOCK != 0) };
        self.add_special(fds::Special::Signal(Arc::new(new)))
    }

    /// The signals of `mask` that wait for this thread or the process.
    pub(super) fn signals_waiting(&self, mask: u64) -> u64 {
        let own = if self.own.targets.any() { self.own.targets.of(task::current_tid()) } else { 0 };
        (self.own.pending.load(Ordering::Acquire) | own) & mask
    }

    /// read: as many records as there are signals and room, waiting for the first unless O_NONBLOCK.
    pub(super) fn read_signals(&mut self, fd: &SignalFd, address: u64, length: u64) -> i64 {
        if length < RECORD {
            return EINVAL;
        }
        let room = (length / RECORD).min(64);
        if !self.accessible(address, room * RECORD, true) {
            return EFAULT;
        }
        loop {
            let mut waiting = self.signals_waiting(fd.mask());
            let mut records = Vec::new();
            while waiting != 0 && ((records.len() as u64) < room * RECORD) {
                let signal = waiting.trailing_zeros() + 1;
                waiting &= waiting - 1;
                if self.take_signal(1 << (signal - 1)).is_some() {
                    let start = records.len();
                    records.resize(start + RECORD as usize, 0);
                    records[start..start + 4].copy_from_slice(&signal.to_le_bytes());
                }
            }
            if !records.is_empty() {
                return if self.put(address, &records) != 0 { EFAULT } else { records.len() as i64 };
            }
            if fd.nonblock.load(Ordering::Acquire) {
                return EAGAIN;
            }
            if self.interrupted() {
                return EINTR;
            }
            self.sleep_unlocked(key(&self.own.pending));
        }
    }
}
