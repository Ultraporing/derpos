//! Threads, waiting, locks and thread local storage.

use super::*;

impl Process {
    /// Makes the program call functions (window procedures) before the system call returns. Each call is the function
    /// and rcx, rdx, r8, r9. The result of the system call is `result`, or the last function's if that is None.
    /// A frame on the program's stack holds the list; the stub `$chain_next` goes through it.
    // The frame: return address, shadow space, the fifth argument of each function (0 at 0x28), count, result,
    // whether that is the answer, index (at 0x48) and the calls from 0x50.
    pub(super) fn call_chain(&mut self, rsp: u64, calls: &[(u64, [u64; 4])], result: Option<u64>) -> Done {
        let Some(first) = calls.first() else { return Done::Return(result.unwrap_or(0)) };
        // a 32 bit program's stubs make the calls themselves (`win32`)
        if let Some(w) = self.win32.as_mut() {
            w.queue_procedures(calls, result);
            return Done::Return(result.unwrap_or(0));
        }
        let size = (0x50 + 40 * calls.len() as u64).div_ceil(16) * 16;
        let Some(at) = rsp.checked_sub(size) else { return Done::Return(0) };
        let Ok(stub) = self.stub_for("$chain_next") else { return Done::Return(0) };
        let mut data = alloc::vec![0u8; size as usize];
        data[0..8].copy_from_slice(&stub.to_le_bytes());
        data[0x30..0x38].copy_from_slice(&(calls.len() as u64).to_le_bytes());
        data[0x38..0x40].copy_from_slice(&result.unwrap_or(0).to_le_bytes());
        data[0x40..0x48].copy_from_slice(&(result.is_some() as u64).to_le_bytes());
        for (i, (function, args)) in calls.iter().enumerate() {
            let at = 0x50 + i * 40;
            data[at..at + 8].copy_from_slice(&function.to_le_bytes());
            for (k, a) in args.iter().enumerate() {
                data[at + 8 + k * 8..at + 16 + k * 8].copy_from_slice(&a.to_le_bytes());
            }
        }
        if self.copy_out(at, &data).is_err() {
            return Done::Return(0);
        }
        Done::Enter(first.0 & !dllcalls::CHECKED, at, first.1)
    }

    /// A spin free lock on a word: 0 free, 1 taken, 2 taken and somebody waits (the futex mutex of Drepper).
    fn srw_acquire(&mut self, address: u64) {
        if !self.accessible(address, 8, true) || address % 8 != 0 {
            return;
        }
        let word = unsafe { &*(address as *const AtomicU64) };
        let mut seen = match word.compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed) {
            Ok(_) => return,
            Err(v) => v,
        };
        loop {
            if seen == 2 || word.compare_exchange(1, 2, Ordering::Relaxed, Ordering::Relaxed).is_err_and(|v| v != 0) {
                self.futex_wait_until(address, 2, None);
            }
            seen = match word.compare_exchange(0, 2, Ordering::Acquire, Ordering::Relaxed) {
                Ok(_) => return,
                Err(v) => v,
            };
            if self.interrupted() {
                return;
            }
        }
    }

    fn srw_release(&mut self, address: u64) {
        if !self.accessible(address, 8, true) || address % 8 != 0 {
            return;
        }
        if unsafe { &*(address as *const AtomicU64) }.swap(0, Ordering::Release) == 2 {
            self.futex_wake(address, 1);
        }
    }

    /// CreateThread: a stack, a thread environment block with its own thread local storage, and the thread.
    /// The handle is a thread object (`sync.rs`); CREATE_SUSPENDED threads go through `ThreadGate` first.
    pub(super) fn create_thread(&mut self, [stack_size, function, parameter, flags]: [u64; 4], id_address: u64) -> u64 {
        let fail = |p: &mut Process, code| {
            p.set_error(code);
            0
        };
        if self.own.live.load(Ordering::Acquire) >= THREAD_LIMIT {
            return fail(self, 8);
        }
        let stack_size = stack_reserve(stack_size, flags) + super::faults::RESERVE;
        let stack = self.mmap(0, stack_size, 3, 0x22, u64::MAX, 0);
        // the thread environment block and the array of its thread local storage
        let block = self.mmap(0, BLOCK_SIZE, 3, 0x22, u64::MAX, 0);
        let suspended = flags & 4 != 0;
        let done = self.new_thread_object(function, suspended);
        if stack < 0 || block < 0 || done == 0 {
            return fail(self, 8);
        }
        let (stack, block) = (stack as u64, block as u64);
        let top = stack + stack_size;
        self.guard_thread_stack(stack..top);
        self.winx.thread_blocks.push((block, stack));
        let return_stub = match self.stub_for("$thread_return") {
            Ok(a) => a,
            Err(_) => return fail(self, 8),
        };
        let ok = (|| -> Result<(), &'static str> {
            self.write_qword(block + 0x08, top)?;
            self.write_qword(block + 0x10, stack)?;
            self.write_qword(block + 0x30, block)?;
            self.write_qword(block + 0x40, self.id as u64)?;
            self.write_qword(block + 0x58, block + 0x1000)?;
            self.write_qword(block + 0x60, WIN_AREA + 0x1000)?;
            self.tls_thread(block + 0x1000)?;
            self.write_qword(top - 0x28, return_stub)
        })();
        if ok.is_err() {
            return fail(self, 8);
        }
        // with DLLs or TLS callbacks to tell, the thread starts in a stub that does so and goes on to its function
        let function = match self.winx.started.is_empty() {
            true => function,
            false => match self.thread_start_stub() {
                Ok(stub) if self.write_qword(block + dllcalls::THREAD_FUNCTION, function).is_ok() => stub,
                _ => return fail(self, 8),
            },
        };
        let entry = match suspended {
            true => match self.stub_for("$thread_gate") {
                Ok(a) => a,
                Err(_) => return fail(self, 8),
            },
            false => function,
        };
        let mut frame = Frame::user(entry, top - 0x28);
        frame.saved[12] = parameter; // rcx
        let pointer = self as *mut Process as usize;
        let (handle, tid) = task::spawn_frame(frame, self.root, pointer, 0, done, block);
        self.own.live.fetch_add(1, Ordering::AcqRel);
        self.own.targets.add(tid, handle.clone()); // thread snapshots list it (toolhelp.rs)
        self.own.threads.lock().push(handle);
        let _ = self.write_qword(block + 0x48, tid as u64);
        if id_address != 0 {
            self.store_dword(id_address, tid);
        }
        done
    }
}

impl Process {
    /// The calling thread ends: its stack and environment block are given back, as on Windows. The first thread's
    /// stay (their place is fixed).
    pub(super) fn release_thread_memory(&mut self) {
        let block = task::gs_base();
        let Some(i) = self.winx.thread_blocks.iter().position(|&(b, _)| b == block) else { return };
        let (_, stack) = self.winx.thread_blocks.swap_remove(i);
        if let Some(j) = self.winx.stacks.iter().position(|s| s.start == stack) {
            let s = self.winx.stacks.swap_remove(j);
            self.unmap(s.start, (s.end - s.start) / PAGE);
        }
        self.unmap(block, BLOCK_SIZE / PAGE);
    }
}

/// The size of a new thread's environment block and thread local storage array.
const BLOCK_SIZE: u64 = 0x2000;

/// The bytes of stack a thread can use. A size without STACK_SIZE_PARAM_IS_A_RESERVATION (0x10000) is a commit size,
/// as on Windows: the reserve stays 1 MiB unless the size is larger. The guard comes on top.
pub(in crate::process) fn stack_reserve(size: u64, flags: u64) -> u64 {
    const DEFAULT: u64 = 1 << 20;
    const MAXIMUM: u64 = 64 << 20;
    let size = size.min(MAXIMUM);
    let reserve = match (size, flags & 0x1_0000 != 0) {
        (0, _) => DEFAULT,
        (_, true) => size.max(1 << 16),
        (_, false) => size.max(DEFAULT).next_multiple_of(DEFAULT),
    };
    reserve.div_ceil(PAGE) * PAGE
}

pub(super) fn call(p: &mut Process, rsp: u64, name: &str, a: [u64; 4]) -> Done {
    let none = Done::Return(0);
    match name {
        // WaitOnAddress(address, &compare, size, milliseconds)
        "WaitOnAddress" => {
            let size = a[2];
            if !matches!(size, 1 | 2 | 4 | 8) || !p.accessible(a[0], size, false) || !p.accessible(a[1], size, false) {
                p.set_error(87);
                return none;
            }
            let deadline = if a[3] & 0xFFFF_FFFF == 0xFFFF_FFFF { None } else { deadline_in(a[3] & 0xFFFF_FFFF) };
            let equal = |p: &mut Process| {
                p.accessible(a[0], size, false)
                    && unsafe {
                        core::slice::from_raw_parts(a[0] as *const u8, size as usize)
                            == core::slice::from_raw_parts(a[1] as *const u8, size as usize)
                    }
            };
            if size == 4 && a[0] % 4 == 0 {
                let expected = unsafe { (a[1] as *const u32).read_unaligned() } as u64;
                if p.futex_wait_until(a[0], expected, deadline) == ETIMEDOUT {
                    p.set_error(1460);
                    return none;
                }
                return Done::Return(1);
            }
            while equal(p) {
                if deadline.is_some_and(|d| cpu::ticks() >= d) {
                    p.set_error(1460);
                    return none;
                }
                if p.interrupted() {
                    break;
                }
                task::sleep(1);
            }
            Done::Return(1)
        }
        "WakeByAddressAll" => {
            p.futex_wake(a[0], u64::MAX);
            none
        }
        "WakeByAddressSingle" => {
            p.futex_wake(a[0], 1);
            none
        }
        "AcquireSRWLockExclusive" | "AcquireSRWLockShared" => {
            p.srw_acquire(a[0]);
            none
        }
        "ReleaseSRWLockExclusive" | "ReleaseSRWLockShared" => {
            p.srw_release(a[0]);
            none
        }
        "TryAcquireSRWLockExclusive" | "TryAcquireSRWLockShared" => Done::Return(
            (p.accessible(a[0], 8, true)
                && unsafe {
                    (&*(a[0] as *const AtomicU64)).compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed).is_ok()
                }) as u64,
        ),
        // SleepConditionVariableSRW(condition, lock, milliseconds, flags)
        "SleepConditionVariableSRW" => {
            if !p.accessible(a[0], 4, true) {
                return none;
            }
            let seen = unsafe { (a[0] as *const u32).read_volatile() } as u64;
            p.srw_release(a[1]);
            let deadline = if a[2] & 0xFFFF_FFFF == 0xFFFF_FFFF { None } else { deadline_in(a[2] & 0xFFFF_FFFF) };
            let r = p.futex_wait_until(a[0], seen, deadline);
            p.srw_acquire(a[1]);
            if r == ETIMEDOUT {
                p.set_error(1460);
                return none;
            }
            Done::Return(1)
        }
        // InitializeSRWLock and InitializeConditionVariable: both start as zero
        "InitializeSRWLock" | "InitializeConditionVariable" => {
            p.store_qword(a[0], 0);
            none
        }
        // SleepConditionVariableCS(condition, section, milliseconds)
        "SleepConditionVariableCS" => Done::Return(p.sleep_on_section(a[0], a[1], a[2]) as u64),
        "WakeConditionVariable" | "WakeAllConditionVariable" => {
            if p.accessible(a[0], 4, true) {
                unsafe { (&*(a[0] as *const AtomicU32)).fetch_add(1, Ordering::Release) };
                p.futex_wake(a[0], if name == "WakeConditionVariable" { 1 } else { u64::MAX });
            }
            none
        }
        "SetThreadDescription" => none,
        // without fibers, their storage is the thread's
        "TlsAlloc" | "FlsAlloc" => {
            if p.winx.tls_slots >= 64 {
                p.set_error(1168);
                return Done::Return(0xFFFF_FFFF);
            }
            p.winx.tls_slots += 1;
            Done::Return(p.winx.tls_slots - 1)
        }
        "TlsFree" | "FlsFree" => Done::Return(1),
        "TlsGetValue" | "TlsSetValue" | "FlsGetValue" | "FlsSetValue" => {
            let slot = task::gs_base() + 0x200 + (a[0] & 63) * 8;
            if a[0] >= 64 || !p.accessible(slot, 8, true) {
                p.set_error(87);
                return none;
            }
            p.set_error(0);
            if name.ends_with("SetValue") {
                unsafe { (slot as *mut u64).write_unaligned(a[1]) };
                Done::Return(1)
            } else {
                Done::Return(unsafe { (slot as *const u64).read_unaligned() })
            }
        }
        "ExitThread" => p.end_thread(rsp, a[0], Vec::new()),
        // CreateThread(attributes, stack size, function, parameter, flags, &id)
        "CreateThread" => {
            let (flags, id_address) = (p.stack_argument(rsp, 0), p.stack_argument(rsp, 1));
            Done::Return(p.create_thread([a[1], a[2], a[3], flags], id_address))
        }
        _ => Done::Next,
    }
}
