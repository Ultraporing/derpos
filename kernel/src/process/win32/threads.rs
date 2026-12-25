//! Threads of 32 bit programs, critical sections and the wait on several handles. A thread has its own environment
//! block, thread local storage and stack in one mapping; FS names the block. Events, mutexes, semaphores and thread
//! handles are the objects of the 64 bit layer (`winapi::sync`): their handles are addresses below 4 GiB.

use super::*;
use crate::cpu::UserDesc;
use crate::process::winapi::stack_reserve;

/// The environment block and, behind it, the frame of the thread's calls.
const BLOCK: u64 = 2 * PAGE;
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
            Some(w) if self.own.live.load(Ordering::Acquire) < THREAD_LIMIT => core::mem::take(&mut w.tls),
            _ => {
                self.set_error(NO_MEMORY);
                return 0;
            }
        };
        let made = self.start_thread32(&templates, size, function as u32, parameter as u32, flags);
        if let Some(w) = self.win32.as_mut() {
            w.tls = templates;
        }
        let Some((handle, tid)) = made else {
            self.set_error(NO_MEMORY);
            return 0;
        };
        if id_address != 0 {
            self.store_dword(id_address, tid);
        }
        handle
    }

    fn start_thread32(
        &mut self,
        templates: &[Vec<u8>],
        size: u64,
        function: u32,
        parameter: u32,
        flags: u64,
    ) -> Option<(u64, u32)> {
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
            let handle = self.new_thread_object(function as u64, flags & SUSPENDED != 0);
            let descriptor = UserDesc { entry: u32::MAX, base: (teb - BASE) as u32, limit: 0xFFF, flags: 0x41 };
            let tls = descriptor.descriptor()?;
            (handle != 0).then_some((esp, handle, tls))
        });
        let Some((esp, handle, tls)) = started else {
            self.unmap(teb, length / PAGE);
            return None;
        };
        let entry = self.win32.as_ref()?.thread_start;
        let frame = Frame::user32(entry as u64, esp);
        let pointer = self as *mut Process as usize;
        // counted before the thread can run: one that ends at once must not take the count below its start
        self.own.live.fetch_add(1, Ordering::AcqRel);
        self.win32.as_mut()?.threads.push(Thread { teb, length });
        let (thread, tid) = task::spawn_win32(frame, self.root, self.compat_root, pointer, tls, teb, handle);
        self.own.targets.add(tid, thread.clone());
        self.own.threads.lock().push(thread);
        // its own id, and the process's; the thread has not passed its gate yet or does not mind
        self.store_dword(teb + 0x20, self.id);
        self.store_dword(teb + 0x24, tid);
        Some((handle, tid))
    }

    /// The memory of a new thread; returns its stack pointer.
    fn fill_thread(
        &mut self,
        templates: &[Vec<u8>],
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
        crate::gui::native::close_thread(self.id as u32, task::current_tid());
        self.thread_ends(code);
        let teb = task::gs_base();
        if let Some(w) = self.win32.as_mut()
            && let Some(i) = w.threads.iter().position(|t| t.teb == teb)
        {
            let thread = w.threads.swap_remove(i);
            self.unmap(thread.teb, thread.length / PAGE);
        }
        self.thread_exit(false, code as i32);
    }

    /// One try to enter the section at `address`; None if that is no section.
    fn enter_section(&mut self, address: u64) -> Option<bool> {
        if address % 4 != 0 || !self.accessible(address, CRITICAL_SECTION, true) {
            return None;
        }
        // SAFETY: aligned, writable memory of the program, checked; atomic because its threads share it
        let [owner, recursion] = [OWNER, RECURSION].map(|at| unsafe { &*((address + at) as *const AtomicU32) });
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
            Err(_) => false,
        };
        Some(entered)
    }

    fn leave_section(&mut self, address: u64) {
        if address % 4 != 0 || !self.accessible(address, CRITICAL_SECTION, true) {
            return;
        }
        // SAFETY: as above
        let [owner, recursion] = [OWNER, RECURSION].map(|at| unsafe { &*((address + at) as *const AtomicU32) });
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
                unsafe { core::ptr::write_bytes(args[0] as *mut u8, 0, CRITICAL_SECTION as usize) }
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
