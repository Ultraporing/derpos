//! Events, semaphores, mutexes, thread handles and waiting for them.
//!
//! An object is a small block in the program's own memory, and its handle is the address of the state word, with a tag
//! before it. So waiting is a futex wait and needs no list of the kernel that another thread could change under it:
//! waiting functions run without the process lock. A program that forges a handle only harms itself.
//!
//! The block: tag (before the handle), state, exit code, count, id, references, priority, thread function.

use super::*;

const TAG: u64 = 0x4445_5250_4F42_4A00; // "DERPOBJ" and the kind below
pub(super) const EVENT_MANUAL: u64 = 1;
pub(super) const EVENT_AUTO: u64 = 2;
pub(super) const SEMAPHORE: u64 = 3;
pub(super) const MUTEX: u64 = 4;
pub(super) const THREAD: u64 = 5;
pub(super) const PROCESS: u64 = 6; // COUNT: the process id (processes.rs)
pub(super) const TIMER_MANUAL: u64 = 7; // timers.rs; COUNT: the period in ticks
pub(super) const TIMER_AUTO: u64 = 8;
pub(super) const FILE_MAPPING: u64 = 9; // mapping.rs: the kernel's own list says what it is
pub(super) const COMPLETION_PORT: u64 = 10; // completion.rs: the kernel's own list says what it is; STATE: packets
pub(super) const JOB: u64 = 11; // jobobj.rs: the kernel's own list says what it is
const ALWAYS: u64 = 0; // not an object

// offsets from the handle
pub(super) const STATE: u64 = 0; // event: set; semaphore: count; mutex: owner; thread: 1 while it runs
pub(super) const EXIT_CODE: u64 = 4;
pub(super) const COUNT: u64 = 8; // semaphore: maximum; mutex: how often taken; thread: how often suspended
pub(super) const REFERENCES: u64 = 16;
pub(super) const PRIORITY: u64 = 20;
pub(super) const FUNCTION: u64 = 24;
const SIZE: u64 = 40; // with the tag

pub(super) const ABANDONED: u32 = u32::MAX; // a mutex whose owner ended without releasing it
const WAIT_ABANDONED: u64 = 0x80;
pub(super) const WAIT_IO_COMPLETION: u64 = 0xC0;
pub(super) const WAIT_TIMEOUT: u64 = 0x102;
pub(super) const WAIT_FAILED: u64 = 0xFFFF_FFFF;
pub(super) const STILL_ACTIVE: u32 = 259;
const MAXIMUM_WAIT: u64 = 64;
/// The most names, owned mutexes and closed blocks kept in the kernel: a program decides how many there would be.
const KEPT: usize = 1024;
const NAME_LENGTH: usize = 260;
/// `GetCurrentThread`, a handle that means the caller.
pub(super) const CURRENT_THREAD: u64 = u64::MAX - 1;

/// What a process keeps about its objects.
pub(super) struct Objects {
    pub(super) held: crate::sync::Mutex<Vec<(u32, u64)>>, // mutexes by owner, to give them up when the thread ends
    names: Vec<(String, u64)>,
    free: Vec<u64>, // blocks of closed objects, used again
    pub(super) main_thread: u64,
}

impl Default for Objects {
    fn default() -> Self {
        let held = crate::sync::Mutex::new(Vec::new());
        Objects { held, names: Vec::new(), free: Vec::new(), main_thread: 0 }
    }
}

impl Process {
    /// The word of an object at `handle + offset`. Callers have checked the handle with `object_kind` or made it.
    pub(super) fn word(&self, handle: u64, offset: u64) -> usercopy::UserU32 {
        usercopy::UserU32::at(handle + offset)
    }

    /// The kind of the object behind `handle`, if it is one.
    pub(super) fn object_kind(&mut self, handle: u64) -> Option<u64> {
        if handle < BASE || handle % 8 != 0 || !self.accessible(handle.wrapping_sub(8), SIZE, true) {
            return None;
        }
        let tag = usercopy::read::<u64>(handle - 8);
        (tag & !0xFF == TAG).then_some(tag & 0xFF).filter(|k| (EVENT_MANUAL..=JOB).contains(k))
    }

    pub(super) fn new_object(&mut self, kind: u64, state: u32, count: u32) -> u64 {
        let handle = match self.winx.waitable.free.pop() {
            Some(handle) => handle,
            None => match self.heap_alloc(SIZE) {
                0 => return 0,
                block => block + 8,
            },
        };
        if !self.accessible(handle - 8, SIZE, true) {
            return 0;
        }
        usercopy::fill(handle, 0, SIZE as usize - 8);
        usercopy::write(handle - 8, TAG | kind);
        self.word(handle, COUNT).store(count, Ordering::Relaxed);
        self.word(handle, REFERENCES).store(1, Ordering::Relaxed);
        self.word(handle, STATE).store(state, Ordering::Release);
        handle
    }

    /// `CreateEvent` and the like: the object that has the name already, or a new one.
    pub(super) fn create_named(&mut self, name: u64, wide: bool, kind: u64, state: u32, count: u32) -> u64 {
        let name = if name == 0 { None } else { self.text_of(name, -1, wide) };
        if name.as_ref().is_some_and(|n| n.len() > NAME_LENGTH || self.winx.waitable.names.len() >= KEPT) {
            self.set_error(8);
            return 0;
        }
        if let Some(name) = &name {
            let found = self.winx.waitable.names.iter().find(|(n, _)| n == name).map(|(_, h)| *h);
            if let Some(handle) = found {
                let found_kind = self.object_kind(handle);
                let events = |k| k == EVENT_MANUAL || k == EVENT_AUTO;
                if found_kind.is_some_and(|k| k == kind || (events(k) && events(kind))) {
                    self.word(handle, REFERENCES).fetch_add(1, Ordering::AcqRel);
                    self.set_error(183);
                    return handle;
                }
                self.set_error(6);
                return 0;
            }
        }
        let handle = self.new_object(kind, state, count);
        self.set_error(if handle == 0 { 8 } else { 0 });
        if let Some(name) = name.filter(|_| handle != 0) {
            self.winx.waitable.names.push((name, handle));
        }
        handle
    }

    /// `OpenEvent` and the like: another handle of the object of this name and of one of these kinds, else 0.
    fn open_object(&mut self, name: u64, wide: bool, kinds: [u64; 2]) -> u64 {
        let found = self.text_of(name, -1, wide).filter(|_| name != 0).and_then(|n| self.named_object(&n));
        match found.filter(|&h| self.object_kind(h).is_some_and(|k| kinds.contains(&k))) {
            Some(handle) => {
                self.word(handle, REFERENCES).fetch_add(1, Ordering::AcqRel);
                handle
            }
            None => {
                self.set_error(2);
                0
            }
        }
    }

    /// The object that has this name.
    pub(super) fn named_object(&self, name: &str) -> Option<u64> {
        self.winx.waitable.names.iter().find(|(n, _)| n == name).map(|(_, h)| *h)
    }

    /// `CloseHandle` of an object: the block is used again after the last handle, unless its thread still runs.
    pub(super) fn close_object(&mut self, handle: u64) {
        let Some(kind) = self.object_kind(handle) else { return };
        if self.word(handle, REFERENCES).fetch_sub(1, Ordering::AcqRel) != 1 {
            return;
        }
        if kind == THREAD && self.word(handle, STATE).load(Ordering::Acquire) != 0 {
            return;
        }
        if kind == FILE_MAPPING {
            self.mapping_closed(handle);
        }
        if kind == COMPLETION_PORT {
            self.port_closed(handle);
        }
        if kind == JOB {
            self.job_closed(handle);
        }
        self.winx.waitable.names.retain(|(_, h)| *h != handle);
        self.winx.waitable.held.lock().retain(|(_, h)| *h != handle);
        if handle == self.winx.waitable.main_thread {
            self.winx.waitable.main_thread = 0;
        }
        usercopy::write(handle - 8, 0u64);
        let free = &mut self.winx.waitable.free;
        if free.len() < KEPT && !free.contains(&handle) {
            free.push(handle);
        }
    }

    /// Takes the object if it is signalled: 0, or `WAIT_ABANDONED`. Else the value of the state word to sleep on.
    fn try_take(&mut self, handle: u64, kind: u64) -> Result<u64, u32> {
        if kind == ALWAYS {
            return Ok(0);
        }
        let word = self.word(handle, STATE);
        let seen = word.load(Ordering::Acquire);
        let swap = |to| word.compare_exchange(seen, to, Ordering::AcqRel, Ordering::Relaxed).is_ok();
        let taken = match kind {
            EVENT_MANUAL | COMPLETION_PORT => seen != 0,
            EVENT_AUTO => seen != 0 && swap(0),
            SEMAPHORE => seen != 0 && swap(seen - 1),
            TIMER_MANUAL | TIMER_AUTO => {
                self.timer_check(handle);
                let set = word.load(Ordering::Acquire) != 0;
                set && (kind == TIMER_MANUAL
                    || word.compare_exchange(1, 0, Ordering::AcqRel, Ordering::Relaxed).is_ok())
            }
            THREAD => seen == 0,
            FILE_MAPPING | JOB => false, // never signalled here
            PROCESS => {
                let id = self.word(handle, COUNT).load(Ordering::Acquire);
                self.process_ended(id)
            }
            _ => {
                let tid = task::current_tid();
                if seen == tid {
                    self.word(handle, COUNT).fetch_add(1, Ordering::Relaxed);
                    true
                } else if (seen == 0 || seen == ABANDONED) && swap(tid) {
                    self.word(handle, COUNT).store(1, Ordering::Relaxed);
                    let mut held = self.winx.waitable.held.lock();
                    if held.len() < KEPT && !held.contains(&(tid, handle)) {
                        held.push((tid, handle));
                    }
                    drop(held);
                    return Ok(if seen == ABANDONED { WAIT_ABANDONED } else { 0 });
                } else {
                    false
                }
            }
        };
        if taken { Ok(0) } else { Err(seen) }
    }

    /// Gives back what `try_take` took, when not everything of a wait for all could be had.
    fn give_back(&mut self, handle: u64, kind: u64) {
        match kind {
            EVENT_AUTO | TIMER_AUTO => self.word(handle, STATE).store(1, Ordering::Release),
            SEMAPHORE => {
                self.word(handle, STATE).fetch_add(1, Ordering::AcqRel);
            }
            MUTEX => {
                self.release_mutex(handle);
            }
            _ => return,
        }
        self.futex_wake(handle, u64::MAX);
    }

    /// `ReleaseSemaphore`: adds `more` to the count. The count before, or None if that is more than the maximum.
    fn release_semaphore(&mut self, handle: u64, more: i32) -> Option<u32> {
        let maximum = self.word(handle, COUNT).load(Ordering::Relaxed);
        let added = self.word(handle, STATE).try_update(Ordering::AcqRel, Ordering::Acquire, |count| {
            u32::try_from(more).ok().filter(|&m| m > 0).and_then(|m| count.checked_add(m)).filter(|&n| n <= maximum)
        });
        added.ok().inspect(|_| {
            self.futex_wake(handle, u64::MAX);
        })
    }

    fn release_mutex(&mut self, handle: u64) -> bool {
        let tid = task::current_tid();
        if self.word(handle, STATE).load(Ordering::Acquire) != tid {
            self.set_error(288); // not the owner
            return false;
        }
        if self.word(handle, COUNT).fetch_sub(1, Ordering::Relaxed) == 1 {
            {
                let mut held = self.winx.waitable.held.lock();
                if let Some(i) = held.iter().position(|&e| e == (tid, handle)) {
                    held.swap_remove(i);
                }
            }
            self.word(handle, STATE).store(0, Ordering::Release);
            self.futex_wake(handle, u64::MAX);
        }
        true
    }

    /// The wait functions: for one of the handles, or for all of them.
    pub(in crate::process) fn wait_for(&mut self, handles: &[u64], all: bool, milliseconds: u64) -> u64 {
        self.wait_objects(handles, all, milliseconds, false)
    }

    /// `wait_for`; an alertable wait also ends (WAIT_IO_COMPLETION) when there is a routine for the thread to run.
    fn wait_objects(&mut self, handles: &[u64], all: bool, milliseconds: u64, alertable: bool) -> u64 {
        let mut objects = Vec::new();
        for (i, &handle) in handles.iter().enumerate() {
            if all && handles[..i].contains(&handle) {
                self.set_error(87);
                return WAIT_FAILED;
            }
            match self.object_kind(handle) {
                Some(FILE_MAPPING) => {
                    self.set_error(6);
                    return WAIT_FAILED;
                }
                Some(kind) => objects.push((i, handle, kind)),
                // nothing, or an address that is no object
                None if handle == 0 || (BASE..CURRENT_THREAD).contains(&handle) => {
                    self.set_error(6);
                    return WAIT_FAILED;
                }
                // other handles (files, the process) are always signalled here
                None => objects.push((i, handle, ALWAYS)),
            }
        }
        if objects.is_empty() {
            return 0;
        }
        let deadline = deadline_in(milliseconds);
        loop {
            self.poll_overlapped(true); // operations of this program end while it waits
            // what to sleep on: the first object that is not to be had
            let mut blocked = None;
            let mut taken = Vec::new();
            let mut abandoned = None;
            for &(i, handle, kind) in &objects {
                match self.try_take(handle, kind) {
                    Ok(result) => {
                        if result == WAIT_ABANDONED {
                            abandoned = abandoned.or(Some(WAIT_ABANDONED + i as u64));
                        }
                        if !all {
                            return result + i as u64;
                        }
                        taken.push((handle, kind));
                    }
                    Err(seen) => {
                        blocked = blocked.or(Some((handle, seen)));
                        if all {
                            break;
                        }
                    }
                }
            }
            let Some((word, seen)) = blocked else { return abandoned.unwrap_or(0) };
            for (handle, kind) in taken {
                self.give_back(handle, kind);
            }
            if alertable && self.has_apc() {
                return WAIT_IO_COMPLETION;
            }
            if deadline.is_some_and(|d| cpu::ticks() >= d) {
                return WAIT_TIMEOUT;
            }
            // with several handles only one can be slept on, and a process ends without a wake: looked at again
            // after a tick
            let mut until = if objects.len() > 1 || objects[0].2 == PROCESS || alertable || self.polling() {
                Some(deadline.unwrap_or(u64::MAX).min(cpu::ticks() + 1))
            } else if matches!(objects[0].2, EVENT_MANUAL | EVENT_AUTO) {
                // another thread may start an operation that sets the event just before the sleep
                Some(deadline.unwrap_or(u64::MAX).min(cpu::ticks() + cpu::TIMER_HZ))
            } else {
                deadline
            };
            if objects.len() == 1 && matches!(objects[0].2, TIMER_MANUAL | TIMER_AUTO) {
                // until it fires; another thread may set it anew just before the sleep, so not longer than 100 ms
                let due = Some(self.timer_due(objects[0].1)).filter(|&due| due != 0).unwrap_or(u64::MAX);
                until = Some(deadline.unwrap_or(u64::MAX).min(due).min(cpu::ticks() + 10));
            }
            if self.futex_wait_until(word, seen as u64, until) == EINTR || self.interrupted() {
                return WAIT_FAILED;
            }
        }
    }

    /// An alertable or plain wait of a 32 bit program, whose routines its stub runs.
    pub(in crate::process) fn wait_alertable(&mut self, handles: &[u64], all: bool, ms: u64, alertable: bool) -> u64 {
        let result = self.wait_objects(handles, all, ms, alertable);
        if result == WAIT_IO_COMPLETION {
            // nothing to run is not possible: the wait ended for a routine
            self.run_apcs(0, result);
        }
        result
    }

    fn wait_multiple(&mut self, [count, array, all, milliseconds]: [u64; 4], alertable: bool) -> u64 {
        let count = count & 0xFFFF_FFFF;
        if count == 0 || count > MAXIMUM_WAIT || !self.accessible(array, count * 8, false) {
            self.set_error(87);
            return WAIT_FAILED;
        }
        let handles: Vec<u64> = (0..count).map(|i| self.peek64(array + i * 8)).collect();
        self.wait_objects(&handles, all as u32 != 0, milliseconds, alertable)
    }

    /// The end of an alertable wait: the routines run first if that is why it ended.
    fn wait_ends(&mut self, rsp: u64, result: u64) -> Done {
        let ran = if result == WAIT_IO_COMPLETION { self.run_apcs(rsp, result) } else { None };
        ran.unwrap_or(Done::Return(result))
    }
}

pub(super) fn call(p: &mut Process, rsp: u64, name: &str, a: [u64; 4]) -> Done {
    let wide = name.ends_with('W');
    let low = |v: u64| v as u32;
    let boolean = |ok: bool| Done::Return(ok as u64);
    match name {
        // CreateEvent(attributes, manual, set, name); CreateEventEx(attributes, name, flags, access)
        "CreateEventA" | "CreateEventW" => {
            let kind = if low(a[1]) != 0 { EVENT_MANUAL } else { EVENT_AUTO };
            Done::Return(p.create_named(a[3], wide, kind, (low(a[2]) != 0) as u32, 0))
        }
        "CreateEventExA" | "CreateEventExW" => {
            let kind = if a[2] & 1 != 0 { EVENT_MANUAL } else { EVENT_AUTO };
            Done::Return(p.create_named(a[1], wide, kind, (a[2] & 2 != 0) as u32, 0))
        }
        // CreateSemaphore(attributes, count, maximum, name)
        "CreateSemaphoreA" | "CreateSemaphoreW" | "CreateSemaphoreExW" => {
            let (count, maximum) = (a[1] as i32, a[2] as i32);
            if maximum <= 0 || count < 0 || count > maximum {
                p.set_error(87);
                return Done::Return(0);
            }
            Done::Return(p.create_named(a[3], wide, SEMAPHORE, count as u32, maximum as u32))
        }
        // CreateMutex(attributes, owned, name); CreateMutexEx(attributes, name, flags, access)
        "CreateMutexA" | "CreateMutexW" | "CreateMutexExW" => {
            let ex = name == "CreateMutexExW";
            let owned = if ex { a[2] & 1 != 0 } else { low(a[1]) != 0 };
            let handle = p.create_named(if ex { a[1] } else { a[2] }, wide, MUTEX, 0, 0);
            let error = p.last_error();
            if owned && handle != 0 && error == 0 {
                let _ = p.try_take(handle, MUTEX);
            }
            Done::Return(handle)
        }
        // OpenEvent, OpenSemaphore, OpenMutex(access, inherit, name): only what has the name already
        "OpenEventA" | "OpenEventW" | "OpenSemaphoreA" | "OpenSemaphoreW" | "OpenMutexA" | "OpenMutexW" => {
            let kinds = match name.as_bytes()[4] {
                b'E' => [EVENT_MANUAL, EVENT_AUTO],
                b'S' => [SEMAPHORE; 2],
                _ => [MUTEX; 2],
            };
            Done::Return(p.open_object(a[2], wide, kinds))
        }
        "SetEvent" | "ResetEvent" => match p.object_kind(a[0]) {
            Some(EVENT_MANUAL | EVENT_AUTO) => {
                let set = name == "SetEvent";
                p.word(a[0], STATE).store(set as u32, Ordering::Release);
                if set {
                    p.futex_wake(a[0], u64::MAX);
                }
                boolean(true)
            }
            _ => {
                p.set_error(6);
                boolean(false)
            }
        },
        // ReleaseSemaphore(handle, how many, &previous)
        "ReleaseSemaphore" => {
            if p.object_kind(a[0]) != Some(SEMAPHORE) {
                p.set_error(6);
                return boolean(false);
            }
            match p.release_semaphore(a[0], a[1] as i32) {
                Some(previous) => {
                    if a[2] != 0 {
                        p.store_dword(a[2], previous);
                    }
                    boolean(true)
                }
                None => {
                    p.set_error(298);
                    boolean(false)
                }
            }
        }
        "ReleaseMutex" => match p.object_kind(a[0]) {
            Some(MUTEX) => boolean(p.release_mutex(a[0])),
            _ => {
                p.set_error(6);
                boolean(false)
            }
        },
        // SignalObjectAndWait(signal, wait, milliseconds, alertable)
        "SignalObjectAndWait" => {
            let signalled = match p.object_kind(a[0]) {
                Some(EVENT_MANUAL | EVENT_AUTO) => {
                    p.word(a[0], STATE).store(1, Ordering::Release);
                    p.futex_wake(a[0], u64::MAX);
                    true
                }
                Some(SEMAPHORE) => {
                    let released = p.release_semaphore(a[0], 1).is_some();
                    p.set_error(if released { 0 } else { 298 });
                    released
                }
                Some(MUTEX) => p.release_mutex(a[0]),
                _ => {
                    p.set_error(6);
                    false
                }
            };
            if !signalled {
                return Done::Return(WAIT_FAILED);
            }
            let result = p.wait_objects(&[a[1]], false, a[2], low(a[3]) != 0);
            p.wait_ends(rsp, result)
        }
        "WaitForSingleObject" => Done::Return(p.wait_for(&[a[0]], false, a[1])),
        // WaitForSingleObjectEx(handle, milliseconds, alertable)
        "WaitForSingleObjectEx" => {
            let result = p.wait_objects(&[a[0]], false, a[1], low(a[2]) != 0);
            p.wait_ends(rsp, result)
        }
        // WaitForMultipleObjects(count, &handles, all, milliseconds), and alertable for Ex
        "WaitForMultipleObjects" => Done::Return(p.wait_multiple(a, false)),
        "WaitForMultipleObjectsEx" => {
            let alertable = low(p.stack_argument(rsp, 0)) != 0;
            let result = p.wait_multiple(a, alertable);
            p.wait_ends(rsp, result)
        }
        _ => Done::Next,
    }
}
