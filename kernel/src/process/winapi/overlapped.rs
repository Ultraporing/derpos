//! Overlapped I/O: ReadFile, WriteFile and ConnectNamedPipe with an OVERLAPPED on a handle that was opened with
//! FILE_FLAG_OVERLAPPED. What cannot be done at once is queued with the process (at most `MAX_PENDING` operations and
//! `MAX_BYTES` of data waiting to be written) and finished by whoever runs: the wait functions, the calls that ask for
//! a result, and every other call once per tick. So an operation completes in the process that owns it, never at
//! another time or place (`completion.rs` and `apc.rs` tell it to a completion port or a routine). The program's pointers are checked again at completion: it may have freed the buffer.
//!
//! OVERLAPPED: Internal (the status, 0x103 while pending), InternalHigh (the bytes), the offset, hEvent; the first two
//! and hEvent have the program's pointer size. Sockets (winsock/overlapped.rs) use the same queue.

use super::apc::{Apc, Target};
use super::completion::Ports;
use super::ioops::*;
use super::sync::{EVENT_AUTO, EVENT_MANUAL};
use super::winsock::overlapped::socket_error;
use super::*;
use crate::process::named::Instance;
use crate::sync::Mutex;
use core::sync::atomic::{AtomicU32, AtomicU64};

pub(super) const FLAG_OVERLAPPED: u64 = 0x4000_0000;
const MAX_PENDING: usize = 64;
const MAX_BYTES: usize = 4 << 20;
const PENDING: u32 = 0x103;

pub(super) const IO_PENDING: u32 = 997;
const IO_INCOMPLETE: u32 = 996;
const NOT_FOUND: u32 = 1168;
pub(super) const NO_RESOURCES: u32 = 1450;
const WAIT_TIMEOUT_ERROR: u32 = 258;

/// An overlapped call: the file, the OVERLAPPED, where the count goes (or 0) and the routine of ReadFileEx (or 0).
#[derive(Clone, Copy)]
pub(super) struct Call {
    pub(super) descriptor: u64,
    pub(super) ov: u64,
    pub(super) count: u64,
    pub(super) routine: u64,
    /// The routine of a Winsock call: it gets Winsock's error codes.
    pub(super) wsa: bool,
}

struct Pending {
    call: Call,
    /// The thread that made the call: its routine runs there, and CancelIo is about its own operations.
    tid: u32,
    op: Op,
}

pub(super) struct Queue {
    list: Mutex<Vec<Pending>>,
    count: AtomicU32,
    bytes: AtomicU64,
    last: AtomicU64,
    pub(super) ports: Mutex<Ports>,
    /// Routines that wait for their thread to wait alertably, oldest first (apc.rs).
    pub(super) apcs: Mutex<Vec<Apc>>,
}

/// What a process keeps for overlapped I/O.
#[derive(Default)]
pub(super) struct Overlapped {
    pub(super) queue: Arc<Queue>,
    /// The open files that were made for overlapped use, as `inherit`: bit 0 is descriptor 3.
    flagged: u64,
    /// The stub a routine returns to (apc.rs), 0 until one is needed.
    pub(super) apc_stub: u64,
    /// The files that leave no packet for what succeeds at once, as `flagged` (completion.rs).
    pub(super) quiet: u64,
}

impl Default for Queue {
    fn default() -> Self {
        Queue {
            list: Mutex::new(Vec::new()),
            count: AtomicU32::new(0),
            bytes: AtomicU64::new(0),
            last: AtomicU64::new(0),
            ports: Mutex::new(Ports::default()),
            apcs: Mutex::new(Vec::new()),
        }
    }
}

impl Overlapped {
    /// The child has the overlapped handles among those it inherited (`inherited`: the bits of `inherit`).
    pub(super) fn inherit_from(&mut self, parent: &Overlapped, inherited: u64) {
        self.flagged = parent.flagged & inherited;
    }

    /// Whether an operation is waiting for its end.
    pub(super) fn pending(&self) -> bool {
        self.queue.count.load(Ordering::Acquire) != 0
    }
}

impl Process {
    /// Whether a wait has to look around every tick: an operation or a socket selection is under way.
    pub(super) fn polling(&self) -> bool {
        self.winx.ov.pending() || self.winx.wsa.ready.watching()
    }

    /// Marks the file behind `descriptor` as opened for overlapped use, or not.
    pub(super) fn set_overlapped(&mut self, descriptor: u64, on: bool) {
        if let Some(slot) = descriptor.checked_sub(3).filter(|&s| s < 64) {
            self.winx.ov.flagged = self.winx.ov.flagged & !(1 << slot) | (on as u64) << slot;
        }
    }

    pub(super) fn is_overlapped(&self, descriptor: u64) -> bool {
        descriptor.checked_sub(3).is_some_and(|slot| slot < 64 && self.winx.ov.flagged >> slot & 1 != 0)
    }

    /// A handle is being closed: its waiting operations end cancelled.
    pub(super) fn overlapped_closed(&mut self, descriptor: u64) {
        self.cancel_overlapped(|p| p.call.descriptor == descriptor);
        self.set_overlapped(descriptor, false);
        self.leave_port(descriptor);
    }

    /// The handle became another one (DuplicateHandle that closes its source): so did its waiting operations.
    pub(super) fn overlapped_moved(&mut self, from: u64, to: u64) {
        let queue = self.winx.ov.queue.clone();
        for pending in queue.list.lock().iter_mut().filter(|p| p.call.descriptor == from) {
            pending.call.descriptor = to;
        }
        self.set_overlapped(from, false);
        self.leave_port(from);
    }

    /// The event of an OVERLAPPED, if it has one. Bit 0 of the handle says that no completion port is told.
    fn event_of(&mut self, ov: u64) -> Option<u64> {
        let event = self.value_at(ov + self.event_field()) & !1;
        let event = self.event_address(event);
        matches!(self.object_kind(event), Some(EVENT_MANUAL | EVENT_AUTO)).then_some(event)
    }

    pub(super) fn overlapped_size(&self) -> u64 {
        self.event_field() + self.ptr_size()
    }

    /// Where hEvent lies: behind the status, the bytes and the 64 bit offset.
    fn event_field(&self) -> u64 {
        2 * self.ptr_size() + 8
    }

    /// The status and the bytes of an operation that is over, None while it is pending. The OVERLAPPED was checked.
    pub(super) fn overlapped_status(&mut self, ov: u64) -> Option<(u32, u32)> {
        let status = self.peek32(ov);
        (status != PENDING).then(|| (status, self.peek32(ov + self.ptr_size())))
    }

    /// Writes the result into the OVERLAPPED and tells whoever is to know: the routine, or the event and the port.
    /// `at_once`: in the call itself; one that fails is over with its error. The program's memory is checked now.
    pub(super) fn finish_overlapped(&mut self, call: &Call, tid: u32, (status, bytes): (u32, u32), at_once: bool) {
        let Call { descriptor, ov, routine, wsa, .. } = *call;
        if !self.accessible(ov, self.overlapped_size(), true) {
            return;
        }
        // the status last: a thread that looks at it (HasOverlappedIoCompleted) then reads the bytes
        self.put_value(ov + self.ptr_size(), bytes as u64);
        self.put_value(ov, status as u64);
        let told = !(at_once && is_failure(status));
        if routine != 0 {
            if told {
                self.push_apc(Apc {
                    thread: Target::Id(tid),
                    function: routine,
                    args: [
                        if wsa { socket_error(status) } else { error_of(status) } as u64,
                        bytes as u64,
                        self.program_pointer(ov),
                    ],
                });
            }
            return; // hEvent is the program's own
        }
        if let Some(event) = self.event_of(ov) {
            self.word(event, 0).store(1, Ordering::Release);
            self.futex_wake(event, u64::MAX);
        }
        if told && self.value_at(ov + self.event_field()) & 1 == 0 {
            self.tell_port(descriptor, ov, (status, bytes), at_once);
        }
    }

    /// The end of an operation in the call that started it.
    fn finish_now(&mut self, call: &Call, status: u32, bytes: u32) -> Done {
        self.finish_overlapped(call, task::current_tid(), (status, bytes), true);
        self.overlapped_result(status, bytes, call.count)
    }

    /// What must hold before an operation starts, or its error.
    pub(super) fn may_start(&mut self, call: &Call) -> Result<(), u32> {
        if !self.accessible(call.ov, self.overlapped_size(), true) {
            return Err(998);
        }
        let queue = self.winx.ov.queue.clone();
        if queue.list.lock().iter().any(|p| p.call.ov == call.ov) {
            return Err(87); // the same OVERLAPPED is in use
        }
        // a completion must never be lost for want of room
        if call.routine != 0 { self.room_for_apc(call.descriptor) } else { self.room_in_port(call.descriptor) }
    }

    /// The start of an operation: the status says pending and the event is not signalled.
    pub(super) fn begin_overlapped(&mut self, call: &Call) {
        self.put_value(call.ov, PENDING as u64);
        self.put_value(call.ov + self.ptr_size(), 0);
        if call.routine != 0 {
            return;
        }
        if let Some(event) = self.event_of(call.ov) {
            self.word(event, 0).store(0, Ordering::Release);
        }
    }

    /// Ends the operations that can end. `force` is false for the calls that come all the time: those look at most
    /// once per tick.
    pub(super) fn poll_overlapped(&mut self, force: bool) {
        self.poll_winsock(force);
        let queue = self.winx.ov.queue.clone();
        if queue.count.load(Ordering::Acquire) == 0 {
            return;
        }
        let now = cpu::ticks();
        if !force && queue.last.swap(now, Ordering::AcqRel) == now {
            return;
        }
        // what a socket operation does in the end may need the list free (`ConnectEx` sends its data)
        let mut sockets = Vec::new();
        let mut list = queue.list.lock();
        let mut at = 0;
        while at < list.len() {
            // of two operations on one pipe the later one waits, even if there is something for it by now
            let (earlier, rest) = list.split_at_mut(at);
            let waits = earlier.iter().any(|p| p.op.conflicts(&rest[0].op));
            match if waits { None } else { self.advance(&mut rest[0].op) } {
                Some((status, bytes)) => {
                    let ended = list.remove(at);
                    self.release_queue(&queue, &ended.op);
                    match ended.op {
                        Op::Socket(op) => sockets.push((ended.call, ended.tid, op, status, bytes)),
                        _ => self.finish_overlapped(&ended.call, ended.tid, (status, bytes), false),
                    }
                }
                None => at += 1,
            }
        }
        drop(list);
        for (call, tid, mut op, status, mut bytes) in sockets {
            self.with_own(|p| bytes = p.socket_followup(&mut op, status, bytes));
            self.finish_overlapped(&call, tid, (status, bytes), false);
        }
    }

    fn release_queue(&self, queue: &Queue, op: &Op) {
        queue.count.fetch_sub(1, Ordering::AcqRel);
        queue.bytes.fetch_sub(op.written().map_or(0, |w| w.data.len() as u64), Ordering::AcqRel);
    }

    /// Ends the waiting operations that `hit` names as cancelled. True if there were any.
    fn cancel_overlapped(&mut self, hit: impl Fn(&Pending) -> bool) -> bool {
        self.poll_overlapped(true); // what is done is done
        let queue = self.winx.ov.queue.clone();
        let mut list = queue.list.lock();
        let mut found = false;
        let mut at = 0;
        while at < list.len() {
            if !hit(&list[at]) {
                at += 1;
                continue;
            }
            let ended = list.remove(at);
            self.release_queue(&queue, &ended.op);
            self.finish_overlapped(&ended.call, ended.tid, (CANCELLED, 0), false);
            found = true;
        }
        found
    }

    /// The operations with a routine of a thread that ends: nobody could run it.
    pub(super) fn cancel_routines(&mut self, tid: u32) {
        if self.winx.ov.pending() {
            self.cancel_overlapped(|p| p.tid == tid && p.call.routine != 0);
        }
    }

    pub(super) fn overlapped_fail(&mut self, error: u32) -> Done {
        self.set_error(error);
        Done::Return(0)
    }

    /// The end of an overlapped call that ran: TRUE or the error of the status.
    fn overlapped_result(&mut self, status: u32, bytes: u32, count: u64) -> Done {
        self.store_dword(count, bytes);
        if status == 0 {
            return Done::Return(1);
        }
        self.overlapped_fail(error_of(status))
    }

    /// ReadFile, WriteFile and the Ex functions with an OVERLAPPED: `[handle, buffer, length, &count, ov, routine]`.
    pub(super) fn overlapped_io(&mut self, write: bool, args: [u64; 6]) -> Done {
        let [handle, buffer, length, count, ov, routine] = args;
        let length = length & 0xFFFF_FFFF;
        let Some(descriptor) = self.descriptor_of(handle) else { return self.no_such_handle() };
        let call = Call { descriptor, ov, count, routine, wsa: false };
        if self.is_inet_socket(descriptor) {
            return self.socket_io(write, &call, [buffer, length]);
        }
        if let Err(error) = self.may_start(&call) {
            return self.overlapped_fail(error);
        }
        let end = self.file(descriptor).and_then(|f| f.pipe.clone());
        let Some(end) = end else { return self.overlapped_file(write, &call, [buffer, length]) };
        if let Some(error) = end.instance.as_ref().and_then(|i| i.state_error()) {
            return self.overlapped_fail(error);
        }
        let op = if write {
            self.writing(&end, buffer, length).map(Op::Write)
        } else {
            self.reading(&end, buffer, length).map(Op::Read)
        };
        match op {
            Ok(op) => {
                self.begin_overlapped(&call);
                self.run_overlapped(&call, op, end.nonblock.load(Ordering::Acquire))
            }
            Err(error) => self.overlapped_fail(error),
        }
    }

    /// The write of a buffer into a pipe, or the error. The data is copied, so that the program may reuse the buffer
    /// as with a file.
    pub(super) fn writing(&mut self, end: &PipeEnd, buffer: u64, length: u64) -> Result<Writing, u32> {
        let target = end.target().cloned().ok_or(5u32)?;
        let length = length.min(1 << 20);
        if length != 0 && !self.accessible(buffer, length, false) {
            return Err(998);
        }
        if target.is_message() && length as usize > PIPE_SIZE {
            return Err(87);
        }
        let data = if length == 0 { Vec::new() } else { usercopy::vec(buffer, length as usize) };
        Ok(Writing { target, data, done: 0 })
    }

    /// The read of a pipe into a buffer, or the error.
    pub(super) fn reading(&mut self, end: &PipeEnd, buffer: u64, length: u64) -> Result<Reading, u32> {
        if !end.can_read() {
            return Err(5);
        }
        let length = length.min(1 << 16);
        if length != 0 && !self.accessible(buffer, length, true) {
            return Err(998);
        }
        Ok(Reading { pipe: end.pipe.clone(), message: end.message_read.clone(), buffer, length: length as usize })
    }

    /// The first try of an operation, unless one before it on the same pipe still waits.
    pub(super) fn try_now(&mut self, op: &mut Op) -> Option<(u32, u32)> {
        self.poll_overlapped(true);
        let queue = self.winx.ov.queue.clone();
        let waits = queue.list.lock().iter().any(|p| p.op.conflicts(op));
        let result = if waits { None } else { self.advance(op) };
        if result.is_some() {
            self.poll_overlapped(true); // the other end may wait in this program
        }
        result
    }

    /// Queues an operation; one there is no room for comes back.
    pub(super) fn enqueue(&mut self, call: &Call, op: Op) -> Result<(), Op> {
        let queue = self.winx.ov.queue.clone();
        let size = op.written().map_or(0, |w| w.data.len() as u64);
        {
            let mut list = queue.list.lock();
            if list.len() >= MAX_PENDING || queue.bytes.load(Ordering::Acquire) + size > MAX_BYTES as u64 {
                return Err(op);
            }
            list.push(Pending { call: *call, tid: task::current_tid(), op });
            queue.count.fetch_add(1, Ordering::AcqRel);
            queue.bytes.fetch_add(size, Ordering::AcqRel);
        }
        // a thread that waits for the result already slept without a look at the operations: now there is one
        if call.routine == 0 {
            if let Some(event) = self.event_of(call.ov) {
                self.futex_wake(event, u64::MAX);
            }
            self.wake_port(call.descriptor);
        }
        Ok(())
    }

    /// Tries the operation at once; what is not done is queued, or given up if the pipe never waits.
    fn run_overlapped(&mut self, call: &Call, mut op: Op, nowait: bool) -> Done {
        if let Some((status, bytes)) = self.try_now(&mut op) {
            return self.finish_now(call, status, bytes);
        }
        let given_up = if nowait { Err(op) } else { self.enqueue(call, op) };
        match given_up {
            Ok(()) => self.overlapped_fail(IO_PENDING),
            // a write says how much went in: a retry must not repeat it
            Err(Op::Write(w)) if nowait || w.done > 0 => self.finish_now(call, 0, w.done as u32),
            Err(_) if nowait => self.finish_now(call, PIPE_EMPTY, 0),
            Err(_) => {
                self.finish_now(call, INSUFFICIENT, 0);
                self.overlapped_fail(NO_RESOURCES)
            }
        }
    }

    /// A transaction, or the status it fails with: the call says pending in any case, as on Windows.
    pub(super) fn run_transaction(&mut self, call: &Call, op: Result<Op, u32>) -> Done {
        self.begin_overlapped(call);
        let result = match op {
            Err(status) => Some((status, 0)),
            Ok(mut op) => match self.try_now(&mut op) {
                None => self.enqueue(call, op).err().map(|_| (INSUFFICIENT, 0)),
                over => over,
            },
        };
        if let Some(result) = result {
            self.finish_overlapped(call, task::current_tid(), result, false);
        }
        self.overlapped_fail(IO_PENDING)
    }

    /// A file that is no pipe: done at once, from the offset of the OVERLAPPED.
    fn overlapped_file(&mut self, write: bool, call: &Call, [buffer, length]: [u64; 2]) -> Done {
        let Call { descriptor, ov, .. } = *call;
        let Some(file) = self.file(descriptor).filter(|f| !f.dir) else { return self.overlapped_fail(5) };
        let before = file.at();
        let offset = self.peek64(ov + 2 * self.ptr_size());
        if let Some(file) = self.file(descriptor) {
            file.set_at(offset.min(u32::MAX as u64) as usize);
        }
        let n = if write { self.write(descriptor, buffer, length) } else { self.read(descriptor, buffer, length) };
        if let Some(file) = self.file(descriptor) {
            file.set_at(before);
        }
        let (status, bytes) = match n {
            0 if !write && length > 0 => (END_OF_FILE, 0),
            n if n < 0 => (if n == EFAULT { NO_ACCESS } else { DENIED }, 0),
            n => (0, n as u32),
        };
        self.finish_now(call, status, bytes)
    }

    /// ConnectNamedPipe(handle, ov) on an overlapped handle, with the instance: queued until a client comes.
    pub(super) fn overlapped_connect(&mut self, handle: u64, instance: Arc<Instance>, ov: u64) -> Done {
        let Some(descriptor) = self.descriptor_of(handle) else { return self.no_such_handle() };
        let call = Call { descriptor, ov, count: 0, routine: 0, wsa: false };
        if let Err(error) = self.may_start(&call) {
            return self.overlapped_fail(error);
        }
        self.begin_overlapped(&call);
        self.run_overlapped(&call, Op::Connect(instance), false)
    }

    /// Whether the handle was opened for overlapped use and the call has an OVERLAPPED.
    pub(super) fn wants_overlapped(&mut self, handle: u64, ov: u64) -> bool {
        ov != 0 && self.descriptor_of(handle).is_some_and(|d| self.is_overlapped(d))
    }

    /// GetOverlappedResult(Ex)(handle, ov, &count, wait in ms or None for a plain wait flag). `alertable` is the stack
    /// pointer of a call that lets routines run.
    fn overlapped_wait(&mut self, ov: u64, count: u64, wait: Option<u64>, alertable: Option<u64>) -> Done {
        if !self.accessible(ov, self.overlapped_size(), false) {
            return self.overlapped_fail(998);
        }
        let deadline = wait.and_then(deadline_in);
        loop {
            self.poll_overlapped(true);
            if let Some((status, bytes)) = self.overlapped_status(ov) {
                return self.overlapped_result(status, bytes, count);
            }
            if wait.is_none() {
                return self.overlapped_fail(IO_INCOMPLETE);
            }
            if let Some(done) = alertable.and_then(|rsp| self.run_apcs(rsp, 0)) {
                return done;
            }
            if deadline.is_some_and(|d| cpu::ticks() >= d) {
                return self.overlapped_fail(if wait == Some(0) { IO_INCOMPLETE } else { WAIT_TIMEOUT_ERROR });
            }
            if self.interrupted() {
                return self.overlapped_fail(995);
            }
            self.sleep_unlocked(key(&self.winx.ov)); // a tick at most: the operation may end without a wake
        }
    }
}

pub(super) fn call(p: &mut Process, rsp: u64, name: &str, a: [u64; 4]) -> Done {
    match name {
        // GetOverlappedResult(handle, ov, &count, wait)
        "GetOverlappedResult" => p.overlapped_wait(a[1], a[2], (a[3] & 0xFFFF_FFFF != 0).then_some(0xFFFF_FFFF), None),
        // GetOverlappedResultEx(handle, ov, &count, milliseconds, alertable)
        "GetOverlappedResultEx" => {
            let alertable = p.stack_argument(rsp, 0) & 0xFFFF_FFFF != 0;
            p.overlapped_wait(a[1], a[2], Some(a[3] & 0xFFFF_FFFF), alertable.then_some(rsp))
        }
        "CancelIo" => match p.descriptor_of(a[0]) {
            Some(descriptor) => {
                let tid = task::current_tid();
                p.cancel_overlapped(|p| p.call.descriptor == descriptor && p.tid == tid);
                Done::Return(1)
            }
            None => p.no_such_handle(),
        },
        // CancelIoEx(handle, ov): only what waits is cancelled; nothing to cancel is ERROR_NOT_FOUND
        "CancelIoEx" => match p.descriptor_of(a[0]) {
            Some(descriptor) => {
                if p.cancel_overlapped(|p| p.call.descriptor == descriptor && (a[1] == 0 || p.call.ov == a[1])) {
                    Done::Return(1)
                } else {
                    p.overlapped_fail(NOT_FOUND)
                }
            }
            None => p.no_such_handle(),
        },
        _ => Done::Next,
    }
}
