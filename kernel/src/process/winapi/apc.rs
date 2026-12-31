//! Routines that run in a thread while it waits alertably: the completion routines of ReadFileEx and WriteFileEx and
//! what QueueUserAPC queues.
//!
//! A wait that finds a routine for its thread does not return to the program but enters the routine
//! (`Done::Enter`), on the program's stack below the wait function's frame. The routine returns to the stub
//! `ApcReturn`, which enters the next one, or returns to where the wait was called from, with WAIT_IO_COMPLETION.
//! Only the program's own stack says where that is, so a program that changes it harms itself alone.

use super::overlapped::NO_RESOURCES;
use super::sync::{CURRENT_THREAD, STATE, WAIT_IO_COMPLETION};
use super::*;

/// The most routines that may wait: the program decides how many there would be.
const APC_LIMIT: usize = 1024;
/// The frame below the wait function's: the return address, the routine's 32 bytes, where the wait returns to, its
/// result.
const FRAME: u64 = 0x38;
const BACK: u64 = 0x28;
const RESULT: u64 = 0x30;

pub(super) struct Apc {
    pub(super) thread: Target,
    pub(super) function: u64,
    pub(super) args: [u64; 4],
}

/// The thread a routine is for.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Target {
    Id(u32),
    /// Its thread object (sync.rs), which stays as long as the thread runs.
    Object(u64),
}

impl Target {
    fn is_caller(self) -> bool {
        match self {
            Target::Id(tid) => tid == task::current_tid(),
            Target::Object(handle) => handle == task::clear_tid(),
        }
    }
}

impl Process {
    pub(super) fn push_apc(&self, apc: Apc) {
        self.winx.ov.queue.apcs.lock().push(apc);
    }

    /// Whether a routine waits for the calling thread.
    pub(super) fn has_apc(&self) -> bool {
        self.winx.ov.queue.apcs.lock().iter().any(|a| a.thread.is_caller())
    }

    fn next_apc(&self) -> Option<Apc> {
        let mut apcs = self.winx.ov.queue.apcs.lock();
        let at = apcs.iter().position(|a| a.thread.is_caller())?;
        Some(apcs.remove(at))
    }

    /// The calling thread ends: its routines never run.
    pub(super) fn drop_apcs(&mut self) {
        self.cancel_routines(task::current_tid());
        self.winx.ov.queue.apcs.lock().retain(|a| !a.thread.is_caller());
    }

    /// Before the first routine is queued, under the process lock: the stub it returns to.
    fn prepare_apcs(&mut self) -> Result<(), u32> {
        if self.winx.ov.queue.apcs.lock().len() >= APC_LIMIT {
            return Err(NO_RESOURCES);
        }
        // a 32 bit program's stubs make the calls themselves
        if self.win32.is_none() && self.winx.ov.apc_stub == 0 {
            self.winx.ov.apc_stub = self.stub_for("ApcReturn").map_err(|_| 8u32)?;
        }
        Ok(())
    }

    /// Whether an operation on the file may have a routine: not if the file belongs to a completion port.
    pub(super) fn room_for_apc(&mut self, descriptor: u64) -> Result<(), u32> {
        if self.has_port(descriptor) { Err(87) } else { self.prepare_apcs() }
    }

    /// Runs the routines of the calling thread before the wait function called at `rsp` returns `result` (0: a failure
    /// with the error WAIT_IO_COMPLETION). None if there are none.
    pub(super) fn run_apcs(&mut self, rsp: u64, result: u64) -> Option<Done> {
        if self.win32.is_some() {
            return self.run_apcs32(rsp, result);
        }
        let apc = self.next_apc()?;
        Some(self.enter_apc(apc, rsp, result))
    }

    /// The routines of a 32 bit program go into the list of calls its stub makes (`win32`); the alertable wait is
    /// one of the functions that have such a list, and returns `result`.
    fn run_apcs32(&mut self, rsp: u64, result: u64) -> Option<Done> {
        if !self.has_apc() {
            return None;
        }
        let mut calls = Vec::new();
        while let Some(apc) = self.next_apc() {
            calls.push((apc.function, apc.args));
        }
        // the list is the process's: the wait itself runs without the lock
        while !self.with_own(|p| {
            p.call_chain(rsp, &calls, Some(result));
            // FALSE: the error is WAIT_IO_COMPLETION once the routines, which set errors of their own, are over
            if result == 0
                && let Some(w) = p.win32.as_mut()
            {
                w.fail_after(WAIT_IO_COMPLETION as u32);
            }
        }) {
            task::yield_now();
        }
        Some(Done::Return(result))
    }

    fn enter_apc(&mut self, apc: Apc, back: u64, result: u64) -> Done {
        // as after a call: 8 bytes off a multiple of 16
        let at = (back.wrapping_sub(FRAME + 8) & !15).wrapping_sub(8);
        let stub = self.winx.ov.apc_stub;
        let frame = [(at, stub), (at.wrapping_add(BACK), back), (at.wrapping_add(RESULT), result)];
        if frame.into_iter().any(|(address, value)| self.copy_out(address, &value.to_le_bytes()).is_err()) {
            return Done::Exit(139); // the stack is used up
        }
        Done::Enter(apc.function, at, apc.args)
    }

    /// `ApcReturn`: a routine is over; its `ret` left the stack pointer 8 bytes into the frame.
    fn apc_return(&mut self, rsp: u64) -> Done {
        let at = rsp.wrapping_sub(8);
        let (back, result) = (self.peek64(at.wrapping_add(BACK)), self.peek64(at.wrapping_add(RESULT)));
        if let Some(done) = self.run_apcs(back, result) {
            return done;
        }
        if result == 0 {
            self.set_error(WAIT_IO_COMPLETION as u32);
        }
        Done::Unwind(result, back)
    }

    /// Sleep and SleepEx(milliseconds, alertable). Without the process lock.
    fn sleep_for(&mut self, rsp: u64, ms: u64, alertable: bool) -> Done {
        let ms = ms & 0xFFFF_FFFF;
        let until = if ms == 0xFFFF_FFFF { u64::MAX } else { cpu::ticks() + ms * cpu::TIMER_HZ / 1000 };
        loop {
            self.poll_overlapped(true); // operations of this program end while it sleeps
            if alertable && let Some(done) = self.run_apcs(rsp, WAIT_IO_COMPLETION) {
                return done;
            }
            if cpu::ticks() >= until || self.interrupted() {
                return Done::Return(0);
            }
            task::sleep(1);
        }
    }

    /// ReadFileEx and WriteFileEx(file, buffer, size, overlapped, routine)
    fn io_with_routine(&mut self, write: bool, [file, buffer, size, ov]: [u64; 4], routine: u64) -> Done {
        if routine == 0 {
            return self.overlapped_fail(87);
        }
        self.set_error(0);
        match self.overlapped_io(write, [file, buffer, size, 0, ov, routine]) {
            // under way, or a message that did not fit: the routine gets the result
            Done::Return(0) if matches!(self.last_error(), 997 | 234) => {
                self.set_error(0);
                Done::Return(1)
            }
            done => done,
        }
    }

    /// QueueUserAPC(function, thread, data)
    fn queue_user_apc(&mut self, function: u64, thread: u64, data: u64) -> Result<(), u32> {
        let target = if thread == CURRENT_THREAD {
            Target::Id(task::current_tid())
        } else {
            let handle = self.thread_handle(thread).ok_or(6u32)?;
            if self.word(handle, STATE).load(Ordering::Acquire) == 0 {
                return Err(31); // the thread is over
            }
            Target::Object(handle)
        };
        self.prepare_apcs()?;
        self.push_apc(Apc { thread: target, function, args: [data, 0, 0, 0] });
        Ok(())
    }
}

pub(super) fn call(p: &mut Process, rsp: u64, name: &str, a: [u64; 4]) -> Done {
    match name {
        "Sleep" => p.sleep_for(rsp, a[0], false),
        "SleepEx" => p.sleep_for(rsp, a[0], a[1] & 0xFFFF_FFFF != 0),
        "ApcReturn" => p.apc_return(rsp),
        "ReadFileEx" | "WriteFileEx" => {
            let routine = p.stack_argument(rsp, 0);
            p.io_with_routine(name == "WriteFileEx", a, routine)
        }
        "QueueUserAPC" => match p.queue_user_apc(a[0], a[1], a[2]) {
            Ok(()) => Done::Return(1),
            Err(error) => p.overlapped_fail(error),
        },
        _ => Done::Next,
    }
}
