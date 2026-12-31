//! epoll. Sizes are capped (events per call, entries per epoll) and every user pointer is checked before use. An
//! entry names a descriptor and the open file behind it, so that a number that now means another file never matches:
//! a forked child can use the epoll it inherited, and descriptors 0-2 work also while they are the terminal.
//!
//! Known limit: a file is only reported to a process that holds it itself (one opened after the fork is not seen by
//! the other side).

use super::*;
use alloc::sync::Weak;

const O_CLOEXEC: u64 = 0o2000000;
const EPOLL_CTL_ADD: u64 = 1;
const EPOLL_CTL_DEL: u64 = 2;
const EPOLL_CTL_MOD: u64 = 3;
const EPOLLONESHOT: u32 = 1 << 30;
const EPOLLET: u32 = 1 << 31;
/// Reported whether asked for or not: error and hangup.
const ALWAYS: u32 = 0x18;
/// The most events one `epoll_wait` gives back.
const EVENT_LIMIT: u64 = 1024;
const EEXIST: i64 = -17;
const ENOSPC: i64 = -28;
const EPERM: i64 = -1;

#[derive(Clone)]
struct Entry {
    fd: u64,
    /// The open file description watched. Weak, so that only descriptors hold it: with none left the entry is dropped.
    file: Weak<AtomicUsize>,
    events: u32,
    data: u64,
    /// `EPOLLONESHOT` reported it: off until `EPOLL_CTL_MOD`.
    off: bool,
    /// `EPOLLET`: what the last look saw, the ready events and how much had arrived (`activity`).
    seen: (u32, u64),
}

impl Entry {
    fn same(&self, other: &Entry) -> bool {
        self.fd == other.fd && Weak::ptr_eq(&self.file, &other.file)
    }
}

#[derive(Default)]
pub(super) struct Epoll {
    entries: Lock<Vec<Entry>>,
}

impl Epoll {
    /// The bytes its list of watched files takes.
    pub(super) fn bytes(&self) -> usize {
        self.entries.lock().len() * size_of::<Entry>()
    }
}

impl Process {
    pub(super) fn epoll_create(&mut self, argument: u64, flags: bool) -> i64 {
        // epoll_create has a size that only has to be positive; epoll_create1 has flags
        if flags && argument & !O_CLOEXEC != 0 || !flags && (argument as i32) <= 0 {
            return EINVAL;
        }
        self.add_special(fds::Special::Epoll(Arc::default()))
    }

    fn epoll_of(&mut self, descriptor: u64) -> Result<Arc<Epoll>, i64> {
        match self.special_of(descriptor) {
            Some(fds::Special::Epoll(e)) => Ok(e),
            _ if self.watched(descriptor).is_some() => Err(EINVAL),
            _ => Err(EBADF),
        }
    }

    /// What stands for the open file at `descriptor`: its position, or a fixed one for the terminal.
    fn watched(&mut self, descriptor: u64) -> Option<Arc<AtomicUsize>> {
        if descriptor < 3 && self.stdio[descriptor as usize].is_none() {
            return Some(self.shared.console[descriptor as usize].clone());
        }
        self.file(descriptor).map(|f| f.at.clone())
    }

    /// The descriptor under which this process has the file of `entry`: the one it was added with, or a copy.
    fn holds(&mut self, entry: &Entry) -> Option<u64> {
        let same = |f: Arc<AtomicUsize>| core::ptr::eq(Arc::as_ptr(&f), entry.file.as_ptr());
        if self.watched(entry.fd).is_some_and(same) {
            return Some(entry.fd);
        }
        let count = 3 + self.files.len() as u64;
        (0..count).find(|&fd| self.watched(fd).is_some_and(same))
    }

    /// A count that only grows when something new arrives at the descriptor, for edge triggering. None where there
    /// is none (the terminal, event devices, signalfd): those are reported as level triggered, which loses nothing.
    fn activity(&mut self, descriptor: u64) -> Option<u64> {
        if let Some(special) = self.special_of(descriptor) {
            return special.activity();
        }
        let end = self.file(descriptor).and_then(|f| f.pipe.as_ref())?;
        if end.write {
            return Some(end.pipe.taken.load(Ordering::Acquire));
        }
        let room = end.out.as_ref().map_or(0, |out| out.taken.load(Ordering::Acquire));
        Some(end.pipe.added.load(Ordering::Acquire).wrapping_add(room))
    }

    pub(super) fn epoll_ctl(&mut self, epfd: u64, op: u64, fd: u64, event: u64) -> i64 {
        let epoll = match self.epoll_of(epfd) {
            Ok(e) => e,
            Err(e) => return e,
        };
        if fd == epfd || !(EPOLL_CTL_ADD..=EPOLL_CTL_MOD).contains(&op) {
            return EINVAL;
        }
        let Some(file) = self.watched(fd) else { return EBADF };
        // files and directories cannot be polled, as on Linux; epolls do not nest here
        if let Some(target) = self.file(fd) {
            match &target.special {
                Some(fds::Special::Epoll(_)) => return EINVAL,
                None if target.pipe.is_none() && target.device.is_none() => return EPERM,
                _ => {}
            }
        }
        let (events, data) = if op == EPOLL_CTL_DEL {
            (0, 0)
        } else {
            let Some(raw) = self.take::<12>(event) else { return EFAULT };
            (u32::from_le_bytes(raw[..4].try_into().unwrap()), u64::from_le_bytes(raw[4..].try_into().unwrap()))
        };
        let new = Entry { fd, file: Arc::downgrade(&file), events, data, off: false, seen: (0, 0) };
        // before the list is locked: counting what is held locks each of them
        if op == EPOLL_CTL_ADD && !self.may_hold(size_of::<Entry>()) {
            return ENOMEM;
        }
        let mut entries = epoll.entries.lock();
        // a closed descriptor's entry is gone
        entries.retain(|e| e.file.strong_count() > 0);
        let at = entries.iter().position(|e| e.same(&new));
        match (op, at) {
            (EPOLL_CTL_ADD, Some(_)) => EEXIST,
            (EPOLL_CTL_ADD, None) if entries.len() >= crate::limits::open_files() => ENOSPC,
            (EPOLL_CTL_ADD, None) => {
                if entries.try_reserve(1).is_err() {
                    return ENOMEM;
                }
                entries.push(new);
                0
            }
            (_, None) => ENOENT,
            (EPOLL_CTL_DEL, Some(i)) => {
                entries.remove(i);
                0
            }
            (_, Some(i)) => {
                entries[i] = new;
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
            let mut snapshot: Vec<Entry> = epoll.entries.lock().clone();
            let mut stale = Vec::new();
            let mut changed = Vec::new();
            for (i, entry) in snapshot.iter_mut().enumerate() {
                if entry.file.strong_count() == 0 {
                    stale.push(i);
                    continue;
                }
                if entry.off || out.len() / 12 >= max as usize {
                    continue;
                }
                let Some(fd) = p.holds(entry) else { continue };
                let ready = p.readiness(fd as i32, (entry.events & 0xFFFF) as i16) as u16 as u32;
                let mut report = ready & (entry.events | ALWAYS);
                if entry.events & EPOLLET != 0
                    && let Some(activity) = p.activity(fd)
                {
                    // only what is new: an event that was not ready before, or more has arrived
                    let now = (report, activity);
                    if now != entry.seen {
                        changed.push(i);
                    }
                    if now.1 == entry.seen.1 && report & !entry.seen.0 == 0 {
                        report = 0;
                    }
                    entry.seen = now;
                }
                if report != 0 {
                    out.extend_from_slice(&report.to_le_bytes());
                    out.extend_from_slice(&entry.data.to_le_bytes());
                    if entry.events & EPOLLONESHOT != 0 {
                        entry.off = true;
                        changed.push(i);
                    }
                }
            }
            if !stale.is_empty() || !changed.is_empty() {
                let mut entries = epoll.entries.lock();
                for &i in &changed {
                    if let Some(e) = entries.iter_mut().find(|e| e.same(&snapshot[i])) {
                        (e.off, e.seen) = (snapshot[i].off, snapshot[i].seen);
                    }
                }
                entries.retain(|e| !stale.iter().any(|&i| snapshot[i].same(e)));
            }
            (out.len() / 12) as i64
        });
        if found > 0 && self.put(events, &out) != 0 {
            return EFAULT;
        }
        found
    }
}
