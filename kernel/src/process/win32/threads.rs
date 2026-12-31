//! Threads of 32 bit programs, critical sections and the wait on several handles. A thread has its own environment
//! block, thread local storage and stack in one mapping; FS names the block. Events, mutexes, semaphores and thread
//! handles are the objects of the 64 bit layer (`winapi::sync`): their handles are addresses below 4 GiB.

use super::*;
use crate::cpu::UserDesc;
use crate::process::winapi::stack_reserve;

/// The environment block and, behind it, the frame of the thread's calls.
pub(super) const BLOCK: u64 = 2 * PAGE;
/// MAXIMUM_WAIT_OBJECTS
const MAXIMUM_WAIT: u64 = 64;
/// CREATE_SUSPENDED
const SUSPENDED: u64 = 4;
/// sizeof(CRITICAL_SECTION) of a 32 bit program, and where its recursion count and owner lie.
pub(super) const CRITICAL_SECTION: u64 = 24;
const RECURSION: u64 = 8;
const OWNER: u64 = 12;
/// ERROR_NOT_ENOUGH_MEMORY, ERROR_INVALID_PARAMETER
const NO_MEMORY: u32 = 8;
const INVALID: u32 = 87;

/// What the threads of a program share in the kernel.
#[derive(Default)]
pub(super) struct Shared {
    /// The loader lock: its owner and how often it took it.
    loader: AtomicU32,
    depth: AtomicU32,
    /// The thread that ends the process; the others are stopped.
    pub(super) exiting: Arc<AtomicU32>,
    /// The threads that are on their way out (changed under the process's lock).
    ending: Vec<u32>,
}

/// How long the ending thread waits for the others to stop.
const PARK: u64 = 2 * cpu::TIMER_HZ;

/// A thread the program made.
pub(super) struct Thread {
    /// Its environment block, at the kernel's address: the start of its mapping.
    pub teb: u64,
    length: u64,
}

/// The values a new environment block starts with.
pub(super) struct Block {
    pub tls_array: u32,
    pub stack_top: u64,
    pub stack_low: u64,
}

impl Process {
    /// Fills the environment block at the program's address `teb`: exception list, stack, itself, the process block.
    pub(super) fn write_teb(&mut self, teb: u64, block: Block) -> Result<(), &'static str> {
        let fields = [
            (0, u32::MAX),
            (4, block.stack_top as u32),
            (8, block.stack_low as u32),
            (0x18, teb as u32),
            (0x2C, block.tls_array),
            (0x30, PEB as u32),
        ];
        for (offset, value) in fields {
            self.copy_in(BASE + teb + offset, &value.to_le_bytes(), true, false)?;
        }
        Ok(())
    }

    /// (attributes, stack size, function, parameter, flags, &id)
    fn create_thread32(&mut self, args: &[u64; 8]) -> u64 {
        let [_, size, function, parameter, flags, id_address, ..] = *args;
        let templates = match self.win32.as_mut() {
            Some(w) if crate::limits::thread_room(self.own.live.load(Ordering::Acquire)) => core::mem::take(&mut w.tls),
            _ => {
                self.set_error(NO_MEMORY);
                return 0;
            }
        };
        let made = self.start_thread32(&templates, size, function as u32, parameter as u32, flags, id_address);
        if let Some(w) = self.win32.as_mut() {
            w.tls = templates;
        }
        made.unwrap_or_else(|| {
            self.set_error(NO_MEMORY);
            0
        })
    }

    /// The ids of the process and of the thread whose environment block lies at the kernel's address `teb`.
    pub(in crate::process) fn name_thread(&mut self, teb: u64, tid: u32) {
        // through the frames: the first thread is named by the shell's thread, which has other page tables
        for (offset, value) in [(0x20, self.id), (0x24, tid)] {
            let _ = self.copy_in(teb + offset, &value.to_le_bytes(), true, false);
        }
    }

    fn start_thread32(
        &mut self,
        templates: &[Option<Vec<u8>>],
        size: u64,
        function: u32,
        parameter: u32,
        flags: u64,
        id_address: u64,
    ) -> Option<u64> {
        let mut slot = task::reserve()?;
        if flags & SUSPENDED != 0 {
            slot.suspended(self.doom());
        }
        let stack = stack_reserve(size, flags);
        let tls_room = start::tls_room(templates).next_multiple_of(PAGE);
        // block, thread local storage, a page that stays closed, stack
        let length = BLOCK + tls_room + PAGE + stack;
        let at = self.mmap(0, length, 3, 0x22, u64::MAX, 0);
        if at < 0 {
            return None;
        }
        let teb = at as u64;
        let started = self.fill_thread(templates, teb, tls_room, length, function, parameter).and_then(|esp| {
            let handle = self.new_thread_object(function as u64);
            let descriptor = UserDesc { entry: u32::MAX, base: (teb - BASE) as u32, limit: 0xFFF, flags: 0x41 };
            let tls = descriptor.descriptor()?;
            (handle != 0).then_some((esp, handle, tls))
        });
        let Some((esp, handle, tls)) = started else {
            self.unmap(teb, length / PAGE);
            return None;
        };
        let entry = self.win32.as_ref()?.thread_start;
        let tid = task::reserve_tid();
        self.name_thread(teb, tid);
        if id_address != 0 {
            self.store_dword(id_address, tid);
        }
        let frame = Frame::user32(entry as u64, esp);
        let pointer = self as *mut Process as usize;
        // counted before the thread can run: one that ends at once must not take the count below its start
        self.own.live.fetch_add(1, Ordering::AcqRel);
        self.win32.as_mut()?.threads.push(Thread { teb, length });
        let (thread, _) = task::spawn_win32(slot, frame, self.root, self.compat_root, pointer, tls, teb, handle, tid);
        self.own.targets.add(tid, thread.clone());
        self.own.threads.lock().push(thread);
        Some(handle)
    }

    /// The memory of a new thread; returns its stack pointer.
    fn fill_thread(
        &mut self,
        templates: &[Option<Vec<u8>>],
        teb: u64,
        tls_room: u64,
        length: u64,
        function: u32,
        parameter: u32,
    ) -> Option<u64> {
        let low = teb - BASE;
        let closed = low + BLOCK + tls_room;
        let top = low + length;
        let tls_array = self.place_tls(templates, low + BLOCK).ok()?;
        let block = Block { tls_array, stack_top: top, stack_low: closed + PAGE };
        self.write_teb(low, block).ok()?;
        self.set_present(BASE + closed, BASE + closed + PAGE, false);
        // the function and its parameter, for the start code
        let esp = top - 16;
        for (offset, value) in [(0, function), (4, parameter)] {
            self.copy_in(BASE + esp + offset, &value.to_le_bytes(), true, false).ok()?;
        }
        Some(esp)
    }

    /// The calling thread, not the first one's place, ends with `code`: its handle is signalled, its mutexes are
    /// abandoned and its memory goes back.
    pub(super) fn end_thread32(&mut self, code: u32) {
        let tid = task::current_tid();
        self.unlock_loader(true);
        if let Some(w) = self.win32.as_mut() {
            w.shared.ending.retain(|&t| t != tid);
            w.forget_thread(tid);
        }
        crate::gui::native::close_thread(self.id as u32, tid);
        self.thread_ends(code);
        let teb = task::gs_base();
        self.drop_tls(|extra| extra.teb == teb);
        if let Some(w) = self.win32.as_mut()
            && let Some(i) = w.threads.iter().position(|t| t.teb == teb)
        {
            let thread = w.threads.swap_remove(i);
            self.unmap(thread.teb, thread.length / PAGE);
        }
        self.thread_exit(false, code as i32);
    }

    /// Says when a thread has claimed the end of this 32 bit program.
    pub(in crate::process) fn ending32(&self) -> impl Fn() -> bool + Send + Sync + 'static {
        let exiting = self.win32.as_ref().map(|w| w.shared.exiting.clone());
        move || exiting.as_ref().is_some_and(|e| e.load(Ordering::Acquire) != 0)
    }

    fn shared32(&self) -> Option<&Shared> {
        self.win32.as_ref().map(|w| &w.shared)
    }

    /// Takes the loader lock, which the `DllMain` and TLS callback calls run under; waits without the process's lock.
    pub(super) fn lock_loader(&mut self) {
        let tid = task::current_tid();
        let mut tries = 0u32;
        while let Some(s) = self.shared32() {
            let taken = s.loader.compare_exchange(0, tid, Ordering::Acquire, Ordering::Relaxed);
            if taken.is_ok() || taken == Err(tid) {
                s.depth.fetch_add(1, Ordering::Relaxed);
                return;
            }
            if self.interrupted() {
                return;
            }
            tries = tries.saturating_add(1);
            if tries < 50 { task::yield_now() } else { task::sleep(1) }
        }
    }

    /// Gives the loader lock back once, or `all` of it.
    pub(super) fn unlock_loader(&mut self, all: bool) {
        let tid = task::current_tid();
        let Some(s) = self.shared32().filter(|s| s.loader.load(Ordering::Relaxed) == tid) else { return };
        if all || s.depth.load(Ordering::Relaxed) <= 1 {
            s.depth.store(0, Ordering::Relaxed);
            s.loader.store(0, Ordering::Release);
        } else {
            s.depth.fetch_sub(1, Ordering::Relaxed);
        }
    }

    /// The calling thread is about to end: 0 if it first tells the DLLs, 1 if it is the last one, so that the process
    /// ends, 2 if it is on its way already.
    pub(super) fn leaving(&mut self) -> u64 {
        let tid = task::current_tid();
        let live = self.own.live.load(Ordering::Acquire) as usize;
        let Some(w) = self.win32.as_mut() else { return 2 };
        if w.shared.ending.contains(&tid) {
            return 2;
        }
        w.shared.ending.push(tid);
        u64::from(live <= w.shared.ending.len())
    }

    /// The calling thread ends the process. The first to do so stops the other threads, takes over what they held and
    /// gets 1: it makes the detach calls. 0 if it asked before (from such a call), None if another thread was first,
    /// so that this one is to end. Runs without the process's lock.
    pub(super) fn claim_exit(&mut self, esp: u64) -> Option<u64> {
        let tid = task::current_tid();
        let claimed = self.shared32()?.exiting.compare_exchange(0, tid, Ordering::AcqRel, Ordering::Acquire);
        if let Err(first) = claimed {
            return (first == tid).then_some(0);
        }
        let deadline = cpu::ticks() + PARK;
        while self.own.live.load(Ordering::Acquire) > 1 && cpu::ticks() < deadline && !self.interrupted() {
            task::sleep(1);
        }
        self.own.lock();
        self.abandon_mutexes(|owner| owner != tid);
        if let Some(s) = self.shared32() {
            s.depth.store(1, Ordering::Relaxed);
            s.loader.store(tid, Ordering::Release);
        }
        // the argument of ExitProcess, whose stub called
        let code = self.peek32(BASE + esp + 4);
        if let Some(w) = self.win32.as_mut() {
            w.begin_exit(code);
        }
        self.own.unlock();
        Some(1)
    }

    /// Is another thread ending the process, so that this one has to stop?
    pub(in crate::process) fn stopped32(&self) -> bool {
        let first = self.shared32().map_or(0, |s| s.exiting.load(Ordering::Acquire));
        first != 0 && first != task::current_tid()
    }

    /// One try to enter the section at `address`; None if that is no section.
    fn enter_section(&mut self, address: u64) -> Option<bool> {
        if address % 4 != 0 || !self.accessible(address, CRITICAL_SECTION, true) {
            return None;
        }
        // SAFETY: aligned, writable memory of the program, checked; atomic because its threads share it
        let [owner, recursion] = [OWNER, RECURSION].map(|at| usercopy::UserU32::at(address + at));
        let tid = task::current_tid();
        let entered = match owner.compare_exchange(0, tid, Ordering::Acquire, Ordering::Relaxed) {
            Ok(_) => {
                recursion.store(1, Ordering::Relaxed);
                true
            }
            Err(held) if held == tid => {
                recursion.fetch_add(1, Ordering::Relaxed);
                true
            }
            // the owner was stopped by the end of the process: nobody else would ever leave
            Err(_) if self.shared32().is_some_and(|s| s.exiting.load(Ordering::Acquire) == tid) => {
                owner.store(tid, Ordering::Relaxed);
                recursion.store(1, Ordering::Relaxed);
                true
            }
            Err(_) => false,
        };
        Some(entered)
    }

    fn leave_section(&mut self, address: u64) {
        if address % 4 != 0 || !self.accessible(address, CRITICAL_SECTION, true) {
            return;
        }
        // SAFETY: as above
        let [owner, recursion] = [OWNER, RECURSION].map(|at| usercopy::UserU32::at(address + at));
        if owner.load(Ordering::Relaxed) == task::current_tid() && recursion.fetch_sub(1, Ordering::Relaxed) == 1 {
            owner.store(0, Ordering::Release);
        }
    }

    /// (count, &handles, all, milliseconds): the handles are 32 bit.
    fn wait_multiple32(&mut self, args: &[u64; 8]) -> u64 {
        let (count, array) = (args[0], args[1]);
        if count == 0 || count > MAXIMUM_WAIT || !self.accessible(array, count * 4, false) {
            self.set_error(INVALID);
            return u32::MAX as u64;
        }
        let handles: Vec<u64> = (0..count).map(|i| handle(self.peek32(array + i * 4) as u64)).collect();
        self.wait_for(&handles, args[2] as u32 != 0, args[3])
    }
}

/// A handle of the program as the 64 bit layer knows it: objects lie in the program's mappings, at the kernel's
/// address; the pseudo handles are negative; file handles are small numbers.
pub(super) fn handle(value: u64) -> u64 {
    match value {
        0xFFFF_FFF0.. => value as u32 as i32 as i64 as u64,
        MAPPINGS..STACK_TOP => BASE + value,
        _ => value,
    }
}

/// The answer to `name`, or None if it is not about threads. `args` hold the kernel's addresses already.
pub(super) fn call(p: &mut Process, name: &str, args: &[u64; 8]) -> Option<u64> {
    Some(match name {
        "CreateThread" => p.create_thread32(args),
        "InitializeCriticalSection" | "InitializeCriticalSectionEx" | "InitializeCriticalSectionAndSpinCount" => {
            if p.accessible(args[0], CRITICAL_SECTION, true) {
                // SAFETY: that many writable bytes of the program, checked
                usercopy::fill(args[0], 0, CRITICAL_SECTION as usize);
            }
            (name != "InitializeCriticalSection") as u64
        }
        "EnterCriticalSection" => {
            let mut tries = 0u32;
            while p.enter_section(args[0]) == Some(false) && !p.interrupted() {
                tries = tries.saturating_add(1);
                if tries < 50 { task::yield_now() } else { task::sleep(1) }
            }
            0
        }
        "TryEnterCriticalSection" => p.enter_section(args[0]).unwrap_or(false) as u64,
        "LeaveCriticalSection" => {
            p.leave_section(args[0]);
            0
        }
        "DeleteCriticalSection" => 0,
        "WaitForMultipleObjects" => p.wait_multiple32(args),
        _ => return None,
    })
}
