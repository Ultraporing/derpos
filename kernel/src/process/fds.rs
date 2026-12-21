//! eventfd, timerfd and epoll: descriptors that are not files. Every size is capped (events per call, entries per
//! epoll), every user pointer is checked before use, and an epoll only looks at the descriptor table of the process
//! that made it, so a descriptor number from another process can never name a file by accident.
//!
//! Known limits: an epoll inherited by a forked child answers EINVAL there (the parent's table is the one it watches,
//! and a child that dropped stale entries would damage the parent's), and descriptors 0-2 (the console) cannot be
//! watched: they are not open files here, so `epoll_ctl` answers EBADF.

use super::*;

const O_NONBLOCK: u64 = 0o4000;
const O_CLOEXEC: u64 = 0o2000000;
const EFD_SEMAPHORE: u64 = 1;
const TFD_TIMER_ABSTIME: u64 = 1;
const EPOLL_CTL_ADD: u64 = 1;
const EPOLL_CTL_DEL: u64 = 2;
const EPOLL_CTL_MOD: u64 = 3;
const EPOLLONESHOT: u32 = 1 << 30;
/// Reported whether asked for or not: error and hangup.
const ALWAYS: u32 = 0x18;
/// The most events one `epoll_wait` gives back.
const EVENT_LIMIT: u64 = 1024;
/// The most descriptors one epoll watches.
const ENTRY_LIMIT: usize = 256;
const EEXIST: i64 = -17;
const ENOSPC: i64 = -28;
const EPERM: i64 = -1;
const NS_PER_TICK: u64 = 1_000_000_000 / cpu::TIMER_HZ;

pub(super) struct EventFd {
    count: Lock<u64>,
    semaphore: bool,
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
struct Entry {
    fd: u64,
    /// The open file description watched; an entry whose description is gone (nobody but this epoll holds it) or
    /// is no longer at `fd` is dropped.
    file: Arc<AtomicUsize>,
    events: u32,
    data: u64,
    /// `EPOLLONESHOT` reported it: off until `EPOLL_CTL_MOD`.
    off: bool,
}

pub(super) struct Epoll {
    owner: u32,
    entries: Lock<Vec<Entry>>,
}

#[derive(Clone)]
pub(super) enum Special {
    Event(Arc<EventFd>),
    Timer(Arc<TimerFd>),
    Epoll(Arc<Epoll>),
}

impl Special {
    fn nonblock(&self) -> Option<&AtomicBool> {
        match self {
            Special::Event(e) => Some(&e.nonblock),
            Special::Timer(t) => Some(&t.nonblock),
            Special::Epoll(_) => None,
        }
    }

    /// Which of the poll `events` hold.
    pub(super) fn ready(&self, events: i16) -> i16 {
        match self {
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
            Special::Epoll(_) => 0,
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

fn timespec(ticks: u64) -> [u8; 16] {
    let ns = ticks * NS_PER_TICK;
    [(ns / 1_000_000_000).to_le_bytes(), (ns % 1_000_000_000).to_le_bytes()].concat().try_into().unwrap()
}

impl Process {
    /// A new descriptor for `special`.
    fn add_special(&mut self, special: Special) -> i64 {
        let first = self.files.iter().position(Option::is_none).unwrap_or(self.files.len());
        if first >= OPEN_LIMIT {
            return EMFILE;
        }
        let file = OpenFile {
            pipe: None,
            device: None,
            path: String::new(),
            data: Vec::new(),
            at: Arc::default(),
            writing: false,
            dir: false,
            ranged: None,
            special: Some(special),
        };
        self.add_file(Some(file), first)
    }

    fn special_of(&mut self, descriptor: u64) -> Option<Special> {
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

    pub(super) fn timerfd_settime(&mut self, descriptor: u64, flags: u64, new: u64, old: u64) -> i64 {
        let Some(Special::Timer(timer)) = self.special_of(descriptor) else {
            return if self.file(descriptor).is_some() { EINVAL } else { EBADF };
        };
        if flags & !TFD_TIMER_ABSTIME != 0 {
            return EINVAL;
        }
        let Some(spec) = self.take::<32>(new) else { return EFAULT };
        let word = |i: usize| i64::from_le_bytes(spec[i * 8..i * 8 + 8].try_into().unwrap());
        if (0..4).any(|i| word(i) < 0) || word(1) >= 1_000_000_000 || word(3) >= 1_000_000_000 {
            return EINVAL;
        }
        let (interval, mut value) =
            (ticks_of(word(0) as u64, word(1) as u64), ticks_of(word(2) as u64, word(3) as u64));
        let armed = word(2) != 0 || word(3) != 0;
        let now = cpu::ticks();
        if armed && flags & TFD_TIMER_ABSTIME != 0 {
            // an absolute time on the timer's clock, as a distance from now
            let (seconds, fraction) = if timer.realtime {
                (crate::clock::unix_time(), now % cpu::TIMER_HZ * NS_PER_TICK)
            } else {
                (now / cpu::TIMER_HZ, now % cpu::TIMER_HZ * NS_PER_TICK)
            };
            let (at, here) = (
                word(2) as u64 as u128 * 1_000_000_000 + word(3) as u128,
                seconds as u128 * 1_000_000_000 + fraction as u128,
            );
            value = at.saturating_sub(here).div_ceil(NS_PER_TICK as u128).min(u64::MAX as u128 / 2) as u64;
        }
        let mut before = [0u8; 32];
        {
            let mut state = timer.state.lock();
            if state.next != 0 {
                before[..16].copy_from_slice(&timespec(state.interval));
                before[16..].copy_from_slice(&timespec(state.next.saturating_sub(now)));
            }
            *state = if armed { TimerState { next: (now + value).max(1), interval } } else { TimerState::default() };
        }
        if old != 0 { self.put(old, &before) } else { 0 }
    }

    pub(super) fn timerfd_gettime(&mut self, descriptor: u64, out: u64) -> i64 {
        let Some(Special::Timer(timer)) = self.special_of(descriptor) else {
            return if self.file(descriptor).is_some() { EINVAL } else { EBADF };
        };
        let mut spec = [0u8; 32];
        {
            let state = timer.state.lock();
            if state.next != 0 {
                spec[..16].copy_from_slice(&timespec(state.interval));
                spec[16..].copy_from_slice(&timespec(state.next.saturating_sub(cpu::ticks())));
            }
        }
        self.put(out, &spec)
    }

    /// read on an eventfd or timerfd: 8 bytes, waiting while there is nothing unless O_NONBLOCK.
    pub(super) fn read_special(&mut self, special: &Special, address: u64, length: u64) -> i64 {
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
                Special::Epoll(_) => return EINVAL,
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
    pub(super) fn write_special(&mut self, special: &Special, address: u64, length: u64) -> i64 {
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

    pub(super) fn epoll_create(&mut self, argument: u64, flags: bool) -> i64 {
        // epoll_create has a size that only has to be positive; epoll_create1 has flags
        if flags && argument & !O_CLOEXEC != 0 || !flags && (argument as i32) <= 0 {
            return EINVAL;
        }
        self.add_special(Special::Epoll(Arc::new(Epoll { owner: self.id, entries: Lock::default() })))
    }

    /// The epoll of a descriptor, if this process made it.
    fn epoll_of(&mut self, descriptor: u64) -> Result<Arc<Epoll>, i64> {
        match self.special_of(descriptor) {
            Some(Special::Epoll(e)) if e.owner == self.id => Ok(e),
            Some(_) => Err(EINVAL),
            None if self.file(descriptor).is_some() => Err(EINVAL),
            None => Err(EBADF),
        }
    }

    pub(super) fn epoll_ctl(&mut self, epfd: u64, op: u64, fd: u64, event: u64) -> i64 {
        let epoll = match self.epoll_of(epfd) {
            Ok(e) => e,
            Err(e) => return e,
        };
        if fd == epfd || !(EPOLL_CTL_ADD..=EPOLL_CTL_MOD).contains(&op) {
            return EINVAL;
        }
        let Some(target) = self.file(fd) else { return EBADF };
        // files and directories cannot be polled, as on Linux; epolls do not nest here
        let pollable = target.pipe.is_some() || target.device.is_some();
        match &target.special {
            Some(Special::Epoll(_)) => return EINVAL,
            None if !pollable => return EPERM,
            _ => {}
        }
        let file = target.at.clone();
        let (events, data) = if op == EPOLL_CTL_DEL {
            (0, 0)
        } else {
            let Some(raw) = self.take::<12>(event) else { return EFAULT };
            (u32::from_le_bytes(raw[..4].try_into().unwrap()), u64::from_le_bytes(raw[4..].try_into().unwrap()))
        };
        let mut entries = epoll.entries.lock();
        // a closed descriptor's entry is gone; a number that now names another file does not match either
        entries.retain(|e| Arc::strong_count(&e.file) > 1);
        let at = entries.iter().position(|e| e.fd == fd && Arc::ptr_eq(&e.file, &file));
        match (op, at) {
            (EPOLL_CTL_ADD, Some(_)) => EEXIST,
            (EPOLL_CTL_ADD, None) if entries.len() >= ENTRY_LIMIT => ENOSPC,
            (EPOLL_CTL_ADD, None) => {
                entries.push(Entry { fd, file, events, data, off: false });
                0
            }
            (_, None) => ENOENT,
            (EPOLL_CTL_DEL, Some(i)) => {
                entries.remove(i);
                0
            }
            (_, Some(i)) => {
                entries[i] = Entry { fd, file, events, data, off: false };
                0
            }
        }
    }

    /// epoll_wait and epoll_pwait (the signal mask is checked and not applied).
    pub(super) fn epoll_wait(
        &mut self,
        epfd: u64,
        events: u64,
        max: u64,
        timeout: u64,
        mask: u64,
        mask_size: u64,
    ) -> i64 {
        let epoll = match self.epoll_of(epfd) {
            Ok(e) => e,
            Err(e) => return e,
        };
        if max == 0 || max > EVENT_LIMIT {
            return EINVAL;
        }
        if mask != 0 && (mask_size != 8 || !self.accessible(mask, 8, false)) {
            return if mask_size != 8 { EINVAL } else { EFAULT };
        }
        if !self.accessible(events, max * 12, true) {
            return EFAULT;
        }
        let ms = timeout as i32;
        let deadline = (ms > 0).then(|| cpu::ticks() + (ms as u64 * cpu::TIMER_HZ).div_ceil(1000));
        let mut out: Vec<u8> = Vec::new();
        let found = self.block_until(ms == 0, deadline, |p| {
            out.clear();
            let snapshot: Vec<Entry> = epoll.entries.lock().clone();
            let mut stale = Vec::new();
            let mut fired = Vec::new();
            for (i, entry) in snapshot.iter().enumerate() {
                let here = p.file(entry.fd).is_some_and(|f| Arc::ptr_eq(&f.at, &entry.file));
                // (the snapshot holds one more count than the epoll itself)
                if !here || Arc::strong_count(&entry.file) <= 2 {
                    stale.push(i);
                    continue;
                }
                if entry.off || out.len() / 12 >= max as usize {
                    continue;
                }
                let ready = p.readiness(entry.fd as i32, (entry.events & 0xFFFF) as i16) as u16 as u32;
                let report = ready & (entry.events | ALWAYS);
                if report != 0 {
                    out.extend_from_slice(&report.to_le_bytes());
                    out.extend_from_slice(&entry.data.to_le_bytes());
                    if entry.events & EPOLLONESHOT != 0 {
                        fired.push(i);
                    }
                }
            }
            if !stale.is_empty() || !fired.is_empty() {
                let mut entries = epoll.entries.lock();
                for &i in &fired {
                    let wanted = &snapshot[i];
                    if let Some(e) =
                        entries.iter_mut().find(|e| e.fd == wanted.fd && Arc::ptr_eq(&e.file, &wanted.file))
                    {
                        e.off = true;
                    }
                }
                entries.retain(|e| {
                    !stale.iter().any(|&i| snapshot[i].fd == e.fd && Arc::ptr_eq(&snapshot[i].file, &e.file))
                });
            }
            (out.len() / 12) as i64
        });
        if found > 0 && self.put(events, &out) != 0 {
            return EFAULT;
        }
        found
    }
}
