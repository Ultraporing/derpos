//! eventfd, timerfd and the other descriptors that are not files (epoll.rs, signalfd.rs). Every user pointer is
//! checked before use.

use super::*;

const O_NONBLOCK: u64 = 0o4000;
const O_CLOEXEC: u64 = 0o2000000;
const EFD_SEMAPHORE: u64 = 1;
const TFD_TIMER_ABSTIME: u64 = 1;
const NS_PER_TICK: u64 = 1_000_000_000 / cpu::TIMER_HZ;

pub(super) struct EventFd {
    count: Lock<u64>,
    semaphore: bool,
    written: AtomicU64, // for edge triggered epolls
    nonblock: AtomicBool,
}

#[derive(Default)]
struct TimerState {
    /// The tick of the next expiry; 0 while disarmed.
    next: u64,
    /// Ticks between expiries; 0 for a timer that fires once.
    interval: u64,
}

impl TimerState {
    fn due(&self, now: u64) -> bool {
        self.next != 0 && now >= self.next
    }

    /// The tick of the latest expiry that was not read; 0 if none.
    fn latest(&self, now: u64) -> u64 {
        if !self.due(now) {
            return 0;
        }
        match self.interval {
            0 => self.next,
            i => now - (now - self.next) % i,
        }
    }

    /// Takes the expirations since the last call.
    fn take(&mut self, now: u64) -> u64 {
        if !self.due(now) {
            return 0;
        }
        if self.interval == 0 {
            self.next = 0;
            return 1;
        }
        let count = 1 + (now - self.next) / self.interval;
        self.next += count * self.interval;
        count
    }
}

pub(super) struct TimerFd {
    realtime: bool,
    state: Lock<TimerState>,
    nonblock: AtomicBool,
}

#[derive(Clone)]
pub(super) enum Special {
    Event(Arc<EventFd>),
    Timer(Arc<TimerFd>),
    Epoll(Arc<epoll::Epoll>),
    Signal(Arc<signalfd::SignalFd>),
    Socket(Arc<sock::Sock>),
    Perf(Arc<perf::PerfFd>),
    Dri(Arc<dri::DriFile>),
    Memory(Arc<memfd::MemFd>),
    /// `/proc/<pid>/mem`.
    Mem(Arc<procmem::ProcMem>),
    /// A file of `/sys` that sets something (syspower.rs), with its path.
    Power(Arc<str>),
}

impl Special {
    fn nonblock(&self) -> Option<&AtomicBool> {
        match self {
            Special::Event(e) => Some(&e.nonblock),
            Special::Timer(t) => Some(&t.nonblock),
            Special::Signal(s) => Some(&s.nonblock),
            Special::Socket(s) => Some(s.nonblock()),
            Special::Dri(d) => Some(&d.nonblock),
            Special::Epoll(_) | Special::Perf(_) | Special::Memory(_) | Special::Mem(_) | Special::Power(_) => None,
        }
    }

    /// For edge triggered epolls: changes when something new arrived.
    pub(super) fn activity(&self) -> Option<u64> {
        match self {
            Special::Event(e) => Some(e.written.load(Ordering::Acquire)),
            Special::Timer(t) => Some(t.state.lock().latest(cpu::ticks())),
            Special::Socket(s) => Some(s.activity()),
            _ => None,
        }
    }

    /// Which of the poll `events` hold.
    pub(super) fn ready(&self, events: i16) -> i16 {
        match self {
            Special::Mem(_) => events & 5,
            Special::Event(e) => {
                let count = *e.count.lock();
                (if count > 0 { events & 1 } else { 0 }) | (if count < u64::MAX - 1 { events & 4 } else { 0 })
            }
            Special::Timer(t) => {
                if t.state.lock().due(cpu::ticks()) {
                    events & 1
                } else {
                    0
                }
            }
            Special::Socket(s) => s.ready(events),
            Special::Dri(d) => d.ready(events),
            Special::Memory(_) | Special::Power(_) => events & 5, // a regular file never blocks
            // signalfd needs the process: poll.rs
            Special::Perf(p) => i16::from(p.readable()) & events,
            Special::Epoll(_) | Special::Signal(_) => 0,
        }
    }
}

impl OpenFile {
    /// O_NONBLOCK of a pipe end or a special descriptor.
    pub(super) fn nonblock(&self) -> bool {
        let flag = self.pipe.as_ref().map(|p| &*p.nonblock).or_else(|| self.special.as_ref()?.nonblock());
        flag.is_some_and(|f| f.load(Ordering::Acquire))
    }

    pub(super) fn set_nonblock(&self, on: bool) {
        let flag = self.pipe.as_ref().map(|p| &*p.nonblock).or_else(|| self.special.as_ref()?.nonblock());
        if let Some(flag) = flag {
            flag.store(on, Ordering::Release);
        }
    }
}

/// A time in ticks, rounded up, without overflow.
fn ticks_of(seconds: u64, nanoseconds: u64) -> u64 {
    seconds.min(1 << 32) * cpu::TIMER_HZ + nanoseconds.div_ceil(NS_PER_TICK)
}

fn spec_of(interval: u64, left: u64) -> [i64; 4] {
    let timespec = |ticks: u64| {
        let ns = ticks * NS_PER_TICK;
        [(ns / 1_000_000_000) as i64, (ns % 1_000_000_000) as i64]
    };
    let ([a, b], [c, d]) = (timespec(interval), timespec(left));
    [a, b, c, d]
}

impl Process {
    /// A new descriptor for `special`.
    pub(super) fn add_special(&mut self, special: Special) -> i64 {
        let first = self.files.iter().position(Option::is_none).unwrap_or(self.files.len());
        if first >= crate::limits::open_files() {
            return EMFILE;
        }
        let file = OpenFile {
            pipe: None,
            device: None,
            path: String::new(),
            data: Arc::default(),
            at: Arc::default(),
            writing: false,
            dir: false,
            ranged: None,
            special: Some(special),
        };
        self.add_file(Some(file), first)
    }

    pub(super) fn special_of(&mut self, descriptor: u64) -> Option<Special> {
        self.file(descriptor).and_then(|f| f.special.clone())
    }

    /// eventfd and eventfd2.
    pub(super) fn eventfd(&mut self, initial: u64, flags: u64) -> i64 {
        if flags & !(EFD_SEMAPHORE | O_NONBLOCK | O_CLOEXEC) != 0 {
            return EINVAL;
        }
        self.add_special(Special::Event(Arc::new(EventFd {
            count: Lock::new(initial as u32 as u64),
            semaphore: flags & EFD_SEMAPHORE != 0,
            written: AtomicU64::new(0),
            nonblock: AtomicBool::new(flags & O_NONBLOCK != 0),
        })))
    }

    pub(super) fn timerfd_create(&mut self, clock: u64, flags: u64) -> i64 {
        if !matches!(clock, 0 | 1 | 7) || flags & !(O_NONBLOCK | O_CLOEXEC) != 0 {
            return EINVAL;
        }
        self.add_special(Special::Timer(Arc::new(TimerFd {
            realtime: clock == 0,
            state: Lock::default(),
            nonblock: AtomicBool::new(flags & O_NONBLOCK != 0),
        })))
    }

    /// timerfd_settime and timerfd_gettime with the 64 bit `struct itimerspec`.
    pub(super) fn timerfd_settime(&mut self, descriptor: u64, flags: u64, new: u64, old: u64) -> i64 {
        let Some(spec) = self.take::<32>(new) else { return EFAULT };
        // a 32 bit C library leaves the upper half of the nanoseconds as it was (Linux ignores it there)
        let padding = if self.compat_root != 0 { 0xFFFF_FFFF } else { -1 };
        let words = core::array::from_fn(|i| {
            let value = i64::from_le_bytes(spec[i * 8..i * 8 + 8].try_into().unwrap());
            if i % 2 == 1 { value & padding } else { value }
        });
        match self.arm_timer(descriptor, flags, words) {
            Ok(before) if old != 0 => self.put(old, &before.map(i64::to_le_bytes).concat()),
            Ok(_) => 0,
            Err(e) => e,
        }
    }

    pub(super) fn timerfd_gettime(&mut self, descriptor: u64, out: u64) -> i64 {
        match self.timer_left(descriptor) {
            Ok(spec) => self.put(out, &spec.map(i64::to_le_bytes).concat()),
            Err(e) => e,
        }
    }

    fn timer_of(&mut self, descriptor: u64) -> Result<Arc<TimerFd>, i64> {
        match self.special_of(descriptor) {
            Some(Special::Timer(timer)) => Ok(timer),
            _ => Err(if self.file(descriptor).is_some() { EINVAL } else { EBADF }),
        }
    }

    /// Arms or disarms a timer with `words` (interval and value, each seconds and nanoseconds) and returns what it
    /// was set to before.
    pub(super) fn arm_timer(&mut self, descriptor: u64, flags: u64, words: [i64; 4]) -> Result<[i64; 4], i64> {
        let timer = self.timer_of(descriptor)?;
        if flags & !TFD_TIMER_ABSTIME != 0 {
            return Err(EINVAL);
        }
        if words.iter().any(|&w| w < 0) || words[1] >= 1_000_000_000 || words[3] >= 1_000_000_000 {
            return Err(EINVAL);
        }
        let [every, every_ns, at, at_ns] = words.map(|w| w as u64);
        let (interval, mut value) = (ticks_of(every, every_ns), ticks_of(at, at_ns));
        let armed = at != 0 || at_ns != 0;
        let now = cpu::ticks();
        if armed && flags & TFD_TIMER_ABSTIME != 0 {
            // an absolute time on the timer's clock, as a distance from now
            let (seconds, fraction) = if timer.realtime {
                (crate::clock::unix_time(), now % cpu::TIMER_HZ * NS_PER_TICK)
            } else {
                (now / cpu::TIMER_HZ, now % cpu::TIMER_HZ * NS_PER_TICK)
            };
            let (at, here) =
                (at as u128 * 1_000_000_000 + at_ns as u128, seconds as u128 * 1_000_000_000 + fraction as u128);
            value = at.saturating_sub(here).div_ceil(NS_PER_TICK as u128).min(u64::MAX as u128 / 2) as u64;
        }
        let mut state = timer.state.lock();
        let mut before = [0; 4];
        if state.next != 0 {
            before = spec_of(state.interval, state.next.saturating_sub(now));
        }
        *state = if armed { TimerState { next: (now + value).max(1), interval } } else { TimerState::default() };
        Ok(before)
    }

    /// Interval and time left of a timer, zeros while it is disarmed.
    pub(super) fn timer_left(&mut self, descriptor: u64) -> Result<[i64; 4], i64> {
        let timer = self.timer_of(descriptor)?;
        let state = timer.state.lock();
        Ok(if state.next == 0 { [0; 4] } else { spec_of(state.interval, state.next.saturating_sub(cpu::ticks())) })
    }

    /// read on an eventfd or timerfd: 8 bytes, waiting while there is nothing unless O_NONBLOCK.
    pub(super) fn read_special(&mut self, special: &Special, address: u64, length: u64) -> i64 {
        if let Special::Perf(perf) = special {
            return self.perf_read(perf, address, length);
        }
        if let Special::Dri(file) = special {
            return self.dri_read(file, address, length);
        }
        if let Special::Mem(mem) = special {
            return self.mem_io(mem, address, length, None, false);
        }
        if length < 8 {
            return EINVAL;
        }
        if !self.accessible(address, 8, true) {
            return EFAULT;
        }
        loop {
            let got = match special {
                Special::Event(e) => {
                    let mut count = e.count.lock();
                    let value = if e.semaphore { (*count).min(1) } else { *count };
                    *count -= value;
                    value
                }
                Special::Timer(t) => t.state.lock().take(cpu::ticks()),
                Special::Signal(s) => return self.read_signals(s, address, length),
                _ => {
                    return EINVAL;
                }
            };
            if got > 0 {
                if let Special::Event(e) = special {
                    task::wake(key(&**e)); // room for a waiting writer
                }
                return if self.put(address, &got.to_le_bytes()) != 0 { EFAULT } else { 8 };
            }
            if special.nonblock().is_some_and(|f| f.load(Ordering::Acquire)) {
                return EAGAIN;
            }
            if self.interrupted() {
                return EINTR;
            }
            match special {
                Special::Event(e) => self.sleep_unlocked(key(&**e)),
                _ => self.sleep_unlocked(key(&*self.shared.events)),
            }
        }
    }

    /// write on an eventfd: adds an 8 byte number to the counter.
    /// A file of `/sys` that sets something, opened for writing: as Linux only for who may configure the system.
    pub(super) fn open_setting(&mut self, path: String, free: usize) -> i64 {
        if self.confined() || crate::session::require(crate::session::Right::Config).is_err() {
            return -13; // EACCES
        }
        let file = OpenFile {
            pipe: None,
            device: None,
            special: Some(Special::Power(path.as_str().into())),
            path,
            data: Arc::default(),
            at: Arc::default(),
            writing: false,
            dir: false,
            ranged: None,
        };
        self.add_file(Some(file), free)
    }

    fn write_power(&mut self, path: &str, address: u64, length: u64) -> i64 {
        if length == 0 || length > 64 {
            return EINVAL;
        }
        if !self.accessible(address, length, false) {
            return EFAULT;
        }
        let data = crate::usercopy::vec::<u8>(address, length as usize);
        if syspower::set(path, &data) { length as i64 } else { EINVAL }
    }

    pub(super) fn write_special(&mut self, special: &Special, address: u64, length: u64) -> i64 {
        if let Special::Mem(mem) = special {
            return self.mem_io(mem, address, length, None, true);
        }
        if let Special::Power(path) = special {
            return self.write_power(path, address, length);
        }
        let Special::Event(e) = special else { return EINVAL };
        if length < 8 {
            return EINVAL;
        }
        let Some(raw) = self.take::<8>(address) else { return EFAULT };
        let value = u64::from_le_bytes(raw);
        if value == u64::MAX {
            return EINVAL;
        }
        loop {
            {
                let mut count = e.count.lock();
                if count.checked_add(value).is_some_and(|sum| sum < u64::MAX) {
                    *count += value;
                    e.written.fetch_add(1, Ordering::AcqRel);
                    drop(count);
                    task::wake(key(&**e));
                    task::wake(key(&*self.shared.events)); // a poll or epoll_wait
                    return 8;
                }
            }
            if e.nonblock.load(Ordering::Acquire) {
                return EAGAIN;
            }
            if self.interrupted() {
                return EINTR;
            }
            self.sleep_unlocked(key(&**e));
        }
    }
}
