//! Events, semaphores, mutexes, thread handles and waiting for them.
//!
//! An object is a small block in the program's own memory, and its handle is the address of the state word, with a tag
//! before it. So waiting is a futex wait and needs no list of the kernel that another thread could change under it:
//! waiting functions run without the process lock. A program that forges a handle only harms itself.
//!
//! The block: tag (before the handle), state, exit code, count, id, references, priority, thread function.

use super::*;

const TAG: u64 = 0x4445_5250_4F42_4A00; // "DERPOBJ" and the kind below
const EVENT_MANUAL: u64 = 1;
const EVENT_AUTO: u64 = 2;
const SEMAPHORE: u64 = 3;
const MUTEX: u64 = 4;
const THREAD: u64 = 5;

// offsets from the handle
const STATE: u64 = 0; // event: set; semaphore: count; mutex: owner; thread: 1 while it runs
const EXIT_CODE: u64 = 4;
const COUNT: u64 = 8; // semaphore: maximum; mutex: how often taken; thread: how often suspended
const REFERENCES: u64 = 16;
const PRIORITY: u64 = 20;
const FUNCTION: u64 = 24;
const SIZE: u64 = 40; // with the tag

const ABANDONED: u32 = u32::MAX; // a mutex whose owner ended without releasing it
const WAIT_ABANDONED: u64 = 0x80;
const WAIT_TIMEOUT: u64 = 0x102;
const WAIT_FAILED: u64 = 0xFFFF_FFFF;
const STILL_ACTIVE: u32 = 259;
const MAXIMUM_WAIT: u64 = 64;
/// `GetCurrentThread`, a handle that means the caller.
const CURRENT_THREAD: u64 = u64::MAX - 1;

/// What a process keeps about its objects.
pub(super) struct Objects {
    held: crate::sync::Mutex<Vec<(u32, u64)>>, // mutexes by owner, to give them up when the thread ends
    names: Vec<(String, u64)>,
    free: Vec<u64>, // blocks of closed objects, used again
    main_thread: u64,
}

impl Default for Objects {
    fn default() -> Self {
        let held = crate::sync::Mutex::new(Vec::new());
        Objects { held, names: Vec::new(), free: Vec::new(), main_thread: 0 }
    }
}

impl Process {
    /// The word of an object at `handle + offset`. Callers have checked the handle with `object_kind` or made it.
    fn word(&self, handle: u64, offset: u64) -> &'static AtomicU32 {
        unsafe { &*((handle + offset) as *const AtomicU32) }
    }

    /// The kind of the object behind `handle`, if it is one.
    fn object_kind(&mut self, handle: u64) -> Option<u64> {
        if handle < BASE || handle % 8 != 0 || !self.accessible(handle.wrapping_sub(8), SIZE, true) {
            return None;
        }
        let tag = unsafe { ((handle - 8) as *const u64).read_volatile() };
        (tag & !0xFF == TAG).then_some(tag & 0xFF).filter(|k| (EVENT_MANUAL..=THREAD).contains(k))
    }

    fn new_object(&mut self, kind: u64, state: u32, count: u32) -> u64 {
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
        unsafe {
            core::ptr::write_bytes(handle as *mut u8, 0, SIZE as usize - 8);
            ((handle - 8) as *mut u64).write_volatile(TAG | kind);
        }
        self.word(handle, COUNT).store(count, Ordering::Relaxed);
        self.word(handle, REFERENCES).store(1, Ordering::Relaxed);
        self.word(handle, STATE).store(state, Ordering::Release);
        handle
    }

    /// `CreateEvent` and the like: the object that has the name already, or a new one.
    fn create_named(&mut self, name: u64, wide: bool, kind: u64, state: u32, count: u32) -> u64 {
        let name = if name == 0 { None } else { self.text_of(name, -1, wide) };
        if let Some(name) = &name {
            let found = self.winx.waitable.names.iter().find(|(n, _)| n == name).map(|(_, h)| *h);
            if let Some(handle) = found {
                let found_kind = self.object_kind(handle);
                let events = |k| k == EVENT_MANUAL || k == EVENT_AUTO;
                if found_kind.is_some_and(|k| k == kind || (events(k) && events(kind))) {
                    self.word(handle, REFERENCES).fetch_add(1, Ordering::AcqRel);
                    self.win_error = 183;
                    return handle;
                }
                self.win_error = 6;
                return 0;
            }
        }
        let handle = self.new_object(kind, state, count);
        self.win_error = if handle == 0 { 8 } else { 0 };
        if let Some(name) = name.filter(|_| handle != 0) {
            self.winx.waitable.names.push((name, handle));
        }
        handle
    }

    /// The handle of a thread object for a new thread; `suspended` threads wait in `ThreadGate` for `ResumeThread`.
    pub(super) fn new_thread_object(&mut self, function: u64, suspended: bool) -> u64 {
        let handle = self.new_object(THREAD, 1, suspended as u32);
        if handle != 0 {
            unsafe { ((handle + FUNCTION) as *mut u64).write_volatile(function) }
        }
        handle
    }

    /// The object of the calling thread.
    fn own_thread(&mut self) -> u64 {
        let handle = task::clear_tid();
        if self.object_kind(handle) == Some(THREAD) {
            return handle;
        }
        // the first thread was not made by CreateThread
        if self.object_kind(self.winx.waitable.main_thread) != Some(THREAD) {
            self.winx.waitable.main_thread = self.new_object(THREAD, 1, 0);
        }
        self.winx.waitable.main_thread
    }

    /// A thread handle, with `GetCurrentThread` turned into a real one.
    fn thread_handle(&mut self, handle: u64) -> Option<u64> {
        let handle = if handle == CURRENT_THREAD { self.own_thread() } else { handle };
        (self.object_kind(handle) == Some(THREAD)).then_some(handle)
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
        self.winx.waitable.names.retain(|(_, h)| *h != handle);
        self.winx.waitable.held.lock().retain(|(_, h)| *h != handle);
        if handle == self.winx.waitable.main_thread {
            self.winx.waitable.main_thread = 0;
        }
        unsafe { ((handle - 8) as *mut u64).write_volatile(0) }
        self.winx.waitable.free.push(handle);
    }

    /// The calling thread ends with `code`: it is remembered for `GetExitCodeThread`, and the mutexes it still holds
    /// are abandoned. The state word itself is cleared (and waiters woken) by `thread_exit`.
    pub(super) fn thread_ends(&mut self, code: u32) {
        let handle = task::clear_tid();
        if self.object_kind(handle) == Some(THREAD) {
            self.word(handle, EXIT_CODE).store(code, Ordering::Release);
        }
        let tid = task::current_tid();
        let held: Vec<u64> = {
            let mut held = self.winx.waitable.held.lock();
            let mine = held.iter().filter(|(t, _)| *t == tid).map(|(_, h)| *h).collect();
            held.retain(|(t, _)| *t != tid);
            mine
        };
        for mutex in held {
            if self.object_kind(mutex) == Some(MUTEX) {
                self.word(mutex, STATE).store(ABANDONED, Ordering::Release);
                self.futex_wake(mutex, u64::MAX);
            }
        }
    }

    /// Takes the object if it is signalled: 0, or `WAIT_ABANDONED`. Else the value of the state word to sleep on.
    fn try_take(&mut self, handle: u64, kind: u64) -> Result<u64, u32> {
        let word = self.word(handle, STATE);
        let seen = word.load(Ordering::Acquire);
        let swap = |to| word.compare_exchange(seen, to, Ordering::AcqRel, Ordering::Relaxed).is_ok();
        let taken = match kind {
            EVENT_MANUAL => seen != 0,
            EVENT_AUTO => seen != 0 && swap(0),
            SEMAPHORE => seen != 0 && swap(seen - 1),
            THREAD => seen == 0,
            _ => {
                let tid = task::current_tid();
                if seen == tid {
                    self.word(handle, COUNT).fetch_add(1, Ordering::Relaxed);
                    true
                } else if (seen == 0 || seen == ABANDONED) && swap(tid) {
                    self.word(handle, COUNT).store(1, Ordering::Relaxed);
                    self.winx.waitable.held.lock().push((tid, handle));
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
            EVENT_AUTO => self.word(handle, STATE).store(1, Ordering::Release),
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

    fn release_mutex(&mut self, handle: u64) -> bool {
        let tid = task::current_tid();
        if self.word(handle, STATE).load(Ordering::Acquire) != tid {
            self.win_error = 288; // not the owner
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
    fn wait_for(&mut self, handles: &[u64], all: bool, milliseconds: u64) -> u64 {
        let mut objects = Vec::new();
        for (i, &handle) in handles.iter().enumerate() {
            match self.object_kind(handle) {
                Some(kind) => objects.push((i, handle, kind)),
                // other handles (files, the process) are always signalled here; an address that is no object is wrong
                None if handle >= BASE && handle < CURRENT_THREAD => {
                    self.win_error = 6;
                    return WAIT_FAILED;
                }
                None if !all => return i as u64,
                None => {}
            }
        }
        if objects.is_empty() {
            return 0;
        }
        let deadline = deadline_in(milliseconds);
        loop {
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
            if deadline.is_some_and(|d| cpu::ticks() >= d) {
                return WAIT_TIMEOUT;
            }
            // with several handles only one can be slept on: the others are looked at again after a tick
            let until =
                if objects.len() > 1 { Some(deadline.unwrap_or(u64::MAX).min(cpu::ticks() + 1)) } else { deadline };
            if self.futex_wait_until(word, seen as u64, until) == EINTR || self.interrupted() {
                return WAIT_FAILED;
            }
        }
    }

    fn wait_multiple(&mut self, count: u64, array: u64, all: bool, milliseconds: u64) -> u64 {
        let count = count & 0xFFFF_FFFF;
        if count == 0 || count > MAXIMUM_WAIT || !self.accessible(array, count * 8, false) {
            self.win_error = 87;
            return WAIT_FAILED;
        }
        let handles: Vec<u64> = (0..count).map(|i| self.peek64(array + i * 8)).collect();
        self.wait_for(&handles, all, milliseconds)
    }

    fn duplicate_handle(&mut self, source: u64, target: u64, close_source: bool) -> bool {
        let new = match source {
            CURRENT_THREAD => {
                let handle = self.own_thread();
                if handle != 0 {
                    self.word(handle, REFERENCES).fetch_add(1, Ordering::AcqRel);
                }
                handle
            }
            _ if self.object_kind(source).is_some() => {
                if !close_source {
                    self.word(source, REFERENCES).fetch_add(1, Ordering::AcqRel);
                }
                source
            }
            _ if (HANDLE_BASE..HANDLE_BASE + 0x1_0000).contains(&source) => {
                let descriptor = source - HANDLE_BASE;
                let new = self.duplicate(descriptor, None);
                if new < 0 {
                    self.win_error = 6;
                    return false;
                }
                if close_source {
                    self.close(descriptor);
                }
                new as u64 + HANDLE_BASE
            }
            _ => source,
        };
        if target != 0 {
            self.store_qword(target, new);
        }
        new != 0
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
                p.win_error = 87;
                return Done::Return(0);
            }
            Done::Return(p.create_named(a[3], wide, SEMAPHORE, count as u32, maximum as u32))
        }
        // CreateMutex(attributes, owned, name); CreateMutexEx(attributes, name, flags, access)
        "CreateMutexA" | "CreateMutexW" | "CreateMutexExW" => {
            let ex = name == "CreateMutexExW";
            let owned = if ex { a[2] & 1 != 0 } else { low(a[1]) != 0 };
            let handle = p.create_named(if ex { a[1] } else { a[2] }, wide, MUTEX, 0, 0);
            let error = p.win_error;
            if owned && handle != 0 && error == 0 {
                let _ = p.try_take(handle, MUTEX);
            }
            Done::Return(handle)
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
                p.win_error = 6;
                boolean(false)
            }
        },
        // ReleaseSemaphore(handle, how many, &previous)
        "ReleaseSemaphore" => {
            if p.object_kind(a[0]) != Some(SEMAPHORE) {
                p.win_error = 6;
                return boolean(false);
            }
            let (more, maximum) = (a[1] as i32, p.word(a[0], COUNT).load(Ordering::Relaxed));
            let added = p.word(a[0], STATE).try_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                u32::try_from(more).ok().filter(|&m| m > 0).and_then(|m| count.checked_add(m)).filter(|&n| n <= maximum)
            });
            match added {
                Ok(previous) => {
                    if a[2] != 0 {
                        p.store_dword(a[2], previous);
                    }
                    p.futex_wake(a[0], u64::MAX);
                    boolean(true)
                }
                Err(_) => {
                    p.win_error = 298;
                    boolean(false)
                }
            }
        }
        "ReleaseMutex" => match p.object_kind(a[0]) {
            Some(MUTEX) => boolean(p.release_mutex(a[0])),
            _ => {
                p.win_error = 6;
                boolean(false)
            }
        },
        "WaitForSingleObject" | "WaitForSingleObjectEx" => Done::Return(p.wait_for(&[a[0]], false, a[1])),
        // WaitForMultipleObjects(count, &handles, all, milliseconds)
        "WaitForMultipleObjects" | "WaitForMultipleObjectsEx" => {
            Done::Return(p.wait_multiple(a[0], a[1], low(a[2]) != 0, a[3]))
        }
        // DuplicateHandle(from process, handle, to process, &new, access, inherit, options)
        "DuplicateHandle" => {
            let close_source = p.stack_argument(rsp, 2) & 1 != 0;
            boolean(p.duplicate_handle(a[1], a[3], close_source))
        }
        // a suspended thread starts here and goes on to its function when it was resumed
        "ThreadGate" => {
            let Some(handle) = p.thread_handle(task::clear_tid()) else { return Done::ThreadExit(0) };
            loop {
                let suspended = p.word(handle, COUNT).load(Ordering::Acquire);
                if suspended == 0 {
                    break;
                }
                if p.futex_wait_until(handle + COUNT, suspended as u64, None) == EINTR || p.interrupted() {
                    return Done::ThreadExit(0);
                }
            }
            let function = unsafe { ((handle + FUNCTION) as *const u64).read_volatile() };
            Done::Enter(function, rsp, [a[0], 0, 0, 0])
        }
        "ResumeThread" | "SuspendThread" => {
            let Some(handle) = p.thread_handle(a[0]) else {
                p.win_error = 6;
                return Done::Return(0xFFFF_FFFF);
            };
            let count = p.word(handle, COUNT);
            let suspended = count.load(Ordering::Acquire);
            if name == "ResumeThread" {
                if suspended > 0 {
                    count.store(suspended - 1, Ordering::Release);
                    p.futex_wake(handle + COUNT, u64::MAX);
                }
            } else if suspended > 0 && suspended < 127 {
                count.store(suspended + 1, Ordering::Release);
            } else {
                // a running thread cannot be stopped: saying it was would be worse than refusing
                p.win_error = 5;
                return Done::Return(0xFFFF_FFFF);
            }
            Done::Return(suspended as u64)
        }
        "GetExitCodeThread" => {
            let Some(handle) = p.thread_handle(a[0]) else {
                p.win_error = 6;
                return boolean(false);
            };
            let running = p.word(handle, STATE).load(Ordering::Acquire) != 0;
            let code = if running { STILL_ACTIVE } else { p.word(handle, EXIT_CODE).load(Ordering::Acquire) };
            p.store_dword(a[1], code);
            boolean(true)
        }
        // priorities are kept for the program, the scheduler does not use them
        "SetThreadPriority" | "GetThreadPriority" => {
            let Some(handle) = p.thread_handle(a[0]) else {
                p.win_error = 6;
                return Done::Return(if name == "SetThreadPriority" { 0 } else { 0x7FFF_FFFF });
            };
            if name == "SetThreadPriority" {
                p.word(handle, PRIORITY).store(a[1] as u32, Ordering::Release);
                return boolean(true);
            }
            Done::Return(p.word(handle, PRIORITY).load(Ordering::Acquire) as u64)
        }
        _ => Done::Next,
    }
}
