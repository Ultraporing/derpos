//! Thread handles (suspend, resume, exit code, priority) and `DuplicateHandle`. The objects are those of `sync.rs`.

use super::*;
use sync::{
    ABANDONED, CURRENT_THREAD, EXIT_CODE, FUNCTION, MUTEX, PRIORITY, PROCESS, REFERENCES, STATE, STILL_ACTIVE, THREAD,
};

impl Process {
    /// The handle of a thread object for a new thread.
    pub(in crate::process) fn new_thread_object(&mut self, function: u64) -> u64 {
        let handle = self.new_object(THREAD, 1, 0);
        if handle != 0 {
            usercopy::write(handle + FUNCTION, function);
        }
        handle
    }

    /// Says when this program ends, for a suspended thread of it: that one then goes without running again.
    pub(in crate::process) fn doom(&self) -> impl Fn() -> bool + Send + Sync + 'static {
        let (own, shared) = (self.own.clone(), self.shared.clone());
        let ending32 = self.ending32();
        move || own.exiting.load(Ordering::Acquire) || shared.kill.load(Ordering::Acquire) || ending32()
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
            task::set_clear_tid(self.winx.waitable.main_thread);
        }
        self.winx.waitable.main_thread
    }

    /// A thread handle, with `GetCurrentThread` turned into a real one.
    pub(super) fn thread_handle(&mut self, handle: u64) -> Option<u64> {
        let handle = if handle == CURRENT_THREAD { self.own_thread() } else { handle };
        (self.object_kind(handle) == Some(THREAD)).then_some(handle)
    }

    /// `SuspendThread`: returns once the thread runs no instruction any more, without keeping the process meanwhile
    /// (the other thread may wait for it).
    pub(in crate::process) fn suspend_thread(
        &mut self,
        thread: &task::Control,
        doom: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Option<u32> {
        self.own.unlock();
        let before = thread.suspend(doom);
        self.own.lock();
        before
    }

    /// The calling thread ends with `code`: it is remembered for `GetExitCodeThread`, and the mutexes it still holds
    /// are abandoned. The state word itself is cleared (and waiters woken) by `thread_exit`.
    pub(in crate::process) fn thread_ends(&mut self, code: u32) {
        self.drop_apcs();
        // its thread local storage array gets no more modules
        let array = self.peek64(task::gs_base() + 0x58);
        self.winx.tls_arrays.retain(|a| *a != array);
        let handle = task::clear_tid();
        if self.object_kind(handle) == Some(THREAD) {
            self.word(handle, EXIT_CODE).store(code, Ordering::Release);
        }
        let tid = task::current_tid();
        self.abandon_mutexes(|owner| owner == tid);
    }

    /// The mutexes whose owner is `gone` are free again, and say so to the next one.
    pub(in crate::process) fn abandon_mutexes(&mut self, gone: impl Fn(u32) -> bool) {
        let held: Vec<u64> = {
            let mut held = self.winx.waitable.held.lock();
            let theirs = held.iter().filter(|(t, _)| gone(*t)).map(|(_, h)| *h).collect();
            held.retain(|(t, _)| !gone(*t));
            theirs
        };
        for mutex in held {
            if self.object_kind(mutex) == Some(MUTEX) {
                self.word(mutex, STATE).store(ABANDONED, Ordering::Release);
                self.futex_wake(mutex, u64::MAX);
            }
        }
    }

    /// A duplicate has a buffer of its own. A file that is written goes to the volume first and is written through
    /// from then on, so that no handle stores a stale buffer over what the other wrote.
    pub(super) fn share_writes(&mut self, descriptor: u64) -> bool {
        if !self.file(descriptor).is_some_and(|f| f.writing && f.ranged.is_none()) {
            return true;
        }
        if self.flush(descriptor).is_err() {
            self.set_error(5);
            return false;
        }
        if let Some(file) = self.file(descriptor) {
            file.set_ranged(file.data.len() as u64);
        }
        true
    }

    /// Are both process handles of `DuplicateHandle` this program's? Handles are only moved within it: acting on
    /// this program's table for another process would hand out what that one never had.
    pub(in crate::process) fn own_handles_only(&mut self, from: u64, to: u64) -> bool {
        let [from, to] = [from, to].map(|handle| self.process_handle(handle));
        let own = from == Some(self.id) && to == Some(self.id);
        if !own {
            // ERROR_ACCESS_DENIED for another process, ERROR_INVALID_HANDLE for no process
            self.set_error(if from.is_some() && to.is_some() { 5 } else { 6 });
        }
        own
    }

    /// The new handle of `DuplicateHandle` of `source`, or None and an error.
    pub(in crate::process) fn duplicate_handle(&mut self, source: u64, inherit: bool, close: bool) -> Option<u64> {
        let new = match source {
            CURRENT_THREAD => {
                let handle = self.own_thread();
                if handle != 0 {
                    self.word(handle, REFERENCES).fetch_add(1, Ordering::AcqRel);
                }
                handle
            }
            _ if self.object_kind(source).is_some() => {
                if !close {
                    self.word(source, REFERENCES).fetch_add(1, Ordering::AcqRel);
                }
                source
            }
            _ if (HANDLE_BASE..HANDLE_BASE + 0x1_0000).contains(&source) => {
                let descriptor = source - HANDLE_BASE;
                if self.descriptor_of(source).is_none() {
                    self.set_error(6);
                    return None;
                }
                // the console is not in the file table: its handle stays what it is
                if descriptor < 3 && self.stdio[descriptor as usize].is_none() {
                    return Some(source);
                }
                if !self.share_writes(descriptor) {
                    return None;
                }
                let new = self.duplicate(descriptor, None);
                if new < 0 {
                    self.set_error(6);
                    return None;
                }
                let overlapped = self.is_overlapped(descriptor);
                self.set_overlapped(new as u64, overlapped);
                self.share_port(descriptor, new as u64);
                if close {
                    self.overlapped_moved(descriptor, new as u64);
                    self.close(descriptor);
                }
                self.set_inherit(new as u64, inherit);
                new as u64 + HANDLE_BASE
            }
            _ => source,
        };
        (new != 0).then_some(new)
    }
}

pub(super) fn call(p: &mut Process, rsp: u64, name: &str, a: [u64; 4]) -> Done {
    let boolean = |ok: bool| Done::Return(ok as u64);
    match name {
        // DuplicateHandle(from process, handle, to process, &new, access, inherit, options)
        "DuplicateHandle" => {
            let inherit = p.stack_argument(rsp, 1) & 0xFFFF_FFFF != 0;
            let close = p.stack_argument(rsp, 2) & 1 != 0;
            if !p.own_handles_only(a[0], a[2]) {
                return boolean(false);
            }
            let new = p.duplicate_handle(a[1], inherit, close);
            if let Some(new) = new.filter(|_| a[3] != 0) {
                p.store_qword(a[3], new);
            }
            boolean(new.is_some())
        }
        // where a new 32 bit thread's stub passes before its function
        "ThreadGate" => {
            let Some(handle) = p.thread_handle(task::clear_tid()) else { return Done::ThreadExit(0) };
            let function = usercopy::read::<u64>(handle + FUNCTION);
            Done::Enter(function, rsp, [a[0], 0, 0, 0])
        }
        "ResumeThread" | "SuspendThread" => {
            let resume = name == "ResumeThread";
            if p.object_kind(a[0]) == Some(PROCESS) {
                return Done::Return(p.child_thread_count(a[0], resume));
            }
            let Some(handle) = p.thread_handle(a[0]) else {
                p.set_error(6);
                return Done::Return(0xFFFF_FFFF);
            };
            let thread = task::control(Some(handle).filter(|&h| h != task::clear_tid()));
            let before = match thread {
                Some(thread) if resume => Some(thread.resume()),
                Some(thread) => p.suspend_thread(&thread, p.doom()),
                None => resume.then_some(0), // it has ended
            };
            match before {
                Some(before) => Done::Return(before as u64),
                None => {
                    p.set_error(5);
                    Done::Return(0xFFFF_FFFF)
                }
            }
        }
        "GetExitCodeThread" => {
            let Some(handle) = p.thread_handle(a[0]) else {
                p.set_error(6);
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
                p.set_error(6);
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
