//! Overlapped I/O: ReadFile, WriteFile and ConnectNamedPipe with an OVERLAPPED on a handle that was opened with
//! FILE_FLAG_OVERLAPPED. What cannot be done at once is queued with the process (at most `MAX_PENDING` operations and
//! `MAX_BYTES` of data waiting to be written) and finished by whoever runs: the wait functions, the calls that ask for
//! a result, and every other call once per tick. So an operation completes in the process that owns it, never at
//! another time or place. The program's pointers are checked again at completion: it may have freed the buffer.
//!
//! OVERLAPPED: Internal (the status, 0x103 while pending), InternalHigh (the bytes), the offset, hEvent.

use super::sync::{EVENT_AUTO, EVENT_MANUAL};
use super::*;
use crate::process::named::Instance;
use crate::sync::Mutex;
use core::sync::atomic::{AtomicU32, AtomicU64};

pub(super) const FLAG_OVERLAPPED: u64 = 0x4000_0000;
const MAX_PENDING: usize = 64;
const MAX_BYTES: usize = 4 << 20;
const OVERLAPPED_SIZE: u64 = 32;
const PENDING: u32 = 0x103;

// NTSTATUS values and the error Windows says for them
const BROKEN: u32 = 0xC000_014B;
const CLOSING: u32 = 0xC000_00B1;
const CANCELLED: u32 = 0xC000_0120;
const END_OF_FILE: u32 = 0xC000_0011;
const OVERFLOW: u32 = 0x8000_0005;
const NO_ACCESS: u32 = 0xC000_0005;
const DENIED: u32 = 0xC000_0022;
const ERRORS: [(u32, u32); 6] =
    [(BROKEN, 109), (CLOSING, 232), (CANCELLED, 995), (END_OF_FILE, 38), (OVERFLOW, 234), (NO_ACCESS, 998)];

const IO_PENDING: u32 = 997;
const IO_INCOMPLETE: u32 = 996;
const NOT_FOUND: u32 = 1168;
const NO_RESOURCES: u32 = 1450;
const WAIT_TIMEOUT_ERROR: u32 = 258;

enum Op {
    Read { pipe: Arc<Pipe>, message: Arc<AtomicBool>, buffer: u64, length: usize },
    Write { target: Arc<Pipe>, data: Vec<u8>, done: usize },
    Connect(Arc<Instance>),
}

struct Pending {
    descriptor: u64,
    ov: u64,
    op: Op,
}

pub(super) struct Queue {
    list: Mutex<Vec<Pending>>,
    count: AtomicU32,
    bytes: AtomicU64,
    last: AtomicU64,
}

/// What a process keeps for overlapped I/O.
#[derive(Default)]
pub(super) struct Overlapped {
    queue: Arc<Queue>,
    /// The open files that were made for overlapped use, as `inherit`: bit 0 is descriptor 3.
    flagged: u64,
}

impl Default for Queue {
    fn default() -> Self {
        Queue {
            list: Mutex::new(Vec::new()),
            count: AtomicU32::new(0),
            bytes: AtomicU64::new(0),
            last: AtomicU64::new(0),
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

fn error_of(status: u32) -> u32 {
    ERRORS.iter().find(|e| e.0 == status).map_or(5, |e| e.1)
}

impl Process {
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
        self.cancel_overlapped(Some(descriptor), 0);
        self.set_overlapped(descriptor, false);
    }

    /// Writes the result into the OVERLAPPED and signals its event. The program's memory is checked now.
    fn finish_overlapped(&mut self, ov: u64, status: u32, bytes: u32) {
        if !self.accessible(ov, OVERLAPPED_SIZE, true) {
            return;
        }
        self.store_qword(ov, status as u64);
        self.store_qword(ov + 8, bytes as u64);
        let event = self.peek64(ov + 24) & !1; // bit 0: no completion port
        if matches!(self.object_kind(event), Some(EVENT_MANUAL | EVENT_AUTO)) {
            self.word(event, 0).store(1, Ordering::Release);
            self.futex_wake(event, u64::MAX);
        }
    }

    /// The start of an operation: the status says pending and the event is not signalled.
    fn begin_overlapped(&mut self, ov: u64) {
        self.store_qword(ov, PENDING as u64);
        self.store_qword(ov + 8, 0);
        let event = self.peek64(ov + 24) & !1;
        if matches!(self.object_kind(event), Some(EVENT_MANUAL | EVENT_AUTO)) {
            self.word(event, 0).store(0, Ordering::Release);
        }
    }

    /// Does what can be done now: the status and the bytes if the operation is over.
    fn advance(&mut self, op: &mut Op) -> Option<(u32, u32)> {
        match op {
            Op::Read { pipe, message, buffer, length } => {
                if *length == 0 {
                    return Some((0, 0));
                }
                // the writers first: bytes written before the last close are still read
                let open = pipe.writers.load(Ordering::Acquire) != 0;
                if pipe.bytes.lock().is_empty() {
                    return if open { None } else { Some((BROKEN, 0)) };
                }
                if !self.accessible(*buffer, *length as u64, true) {
                    return Some((NO_ACCESS, 0));
                }
                let (data, more) = pipe.take(*length, message.load(Ordering::Relaxed));
                // SAFETY: the range was checked, and no more than `length` bytes are taken
                unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), *buffer as *mut u8, data.len()) }
                task::wake(key(&**pipe)); // room for a waiting writer
                Some((if more { OVERFLOW } else { 0 }, data.len() as u32))
            }
            Op::Write { target, data, done } => {
                let message = target.is_message();
                while *done < data.len() {
                    if target.readers.load(Ordering::Acquire) == 0 {
                        return Some(if *done > 0 { (0, *done as u32) } else { (CLOSING, 0) });
                    }
                    if message {
                        if !target.put_message(data) {
                            return None;
                        }
                        *done = data.len();
                    } else {
                        let mut bytes = target.bytes.lock();
                        let room = PIPE_SIZE.saturating_sub(bytes.len()).min(data.len() - *done);
                        if room == 0 {
                            return None;
                        }
                        bytes.extend(&data[*done..*done + room]);
                        *done += room;
                    }
                    task::wake(key(&**target));
                }
                Some((0, *done as u32))
            }
            Op::Connect(instance) => instance.is_claimed().then_some((0, 0)),
        }
    }

    /// Ends the operations that can end. `force` is false for the calls that come all the time: those look at most
    /// once per tick.
    pub(super) fn poll_overlapped(&mut self, force: bool) {
        let queue = self.winx.ov.queue.clone();
        if queue.count.load(Ordering::Acquire) == 0 {
            return;
        }
        let now = cpu::ticks();
        if !force && queue.last.swap(now, Ordering::AcqRel) == now {
            return;
        }
        let mut list = queue.list.lock();
        let mut at = 0;
        while at < list.len() {
            match self.advance(&mut list[at].op) {
                Some((status, bytes)) => {
                    let ended = list.remove(at);
                    self.release_queue(&queue, &ended.op);
                    self.finish_overlapped(ended.ov, status, bytes);
                }
                None => at += 1,
            }
        }
    }

    fn release_queue(&self, queue: &Queue, op: &Op) {
        queue.count.fetch_sub(1, Ordering::AcqRel);
        if let Op::Write { data, .. } = op {
            queue.bytes.fetch_sub(data.len() as u64, Ordering::AcqRel);
        }
    }

    /// Ends the waiting operations of a descriptor (or of all) as cancelled; `ov` 0 is every one. True if any ended.
    fn cancel_overlapped(&mut self, descriptor: Option<u64>, ov: u64) -> bool {
        self.poll_overlapped(true); // what is done is done
        let queue = self.winx.ov.queue.clone();
        let mut list = queue.list.lock();
        let mut found = false;
        let mut at = 0;
        while at < list.len() {
            let hit = descriptor.is_none_or(|d| list[at].descriptor == d) && (ov == 0 || list[at].ov == ov);
            if !hit {
                at += 1;
                continue;
            }
            let ended = list.remove(at);
            self.release_queue(&queue, &ended.op);
            self.finish_overlapped(ended.ov, CANCELLED, 0);
            found = true;
        }
        found
    }

    fn overlapped_fail(&mut self, error: u32) -> Done {
        self.win_error = error;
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

    /// ReadFile and WriteFile with an OVERLAPPED on an overlapped handle: `[handle, buffer, length, &count, ov]`.
    pub(super) fn overlapped_io(&mut self, write: bool, args: [u64; 5]) -> Done {
        let [handle, buffer, length, count, ov] = args;
        let length = length & 0xFFFF_FFFF;
        let Some(descriptor) = self.descriptor_of(handle) else { return self.no_such_handle() };
        if !self.accessible(ov, OVERLAPPED_SIZE, true) {
            return self.overlapped_fail(998);
        }
        let end = self.file(descriptor).and_then(|f| f.pipe.clone());
        let Some(end) = end else { return self.overlapped_file(write, descriptor, [buffer, length, count, ov]) };
        if let Some(error) = end.instance.as_ref().and_then(|i| i.state_error()) {
            return self.overlapped_fail(error);
        }
        let queue = self.winx.ov.queue.clone();
        if queue.list.lock().iter().any(|p| p.ov == ov) {
            return self.overlapped_fail(87); // the same OVERLAPPED is in use
        }
        let op = if write {
            let Some(target) = end.target().cloned() else { return self.overlapped_fail(5) };
            let length = length.min(1 << 20);
            if !self.accessible(buffer, length, false) {
                return self.overlapped_fail(998);
            }
            if target.is_message() && length as usize > PIPE_SIZE {
                return self.overlapped_fail(87);
            }
            // SAFETY: just checked; copied, so that the program may reuse the buffer as with a file
            let data = unsafe { core::slice::from_raw_parts(buffer as *const u8, length as usize) }.to_vec();
            Op::Write { target, data, done: 0 }
        } else {
            if !end.can_read() {
                return self.overlapped_fail(5);
            }
            let length = length.min(1 << 16) as usize;
            if !self.accessible(buffer, length as u64, true) {
                return self.overlapped_fail(998);
            }
            Op::Read { pipe: end.pipe.clone(), message: end.message_read.clone(), buffer, length }
        };
        self.begin_overlapped(ov);
        self.run_overlapped(descriptor, ov, op, count)
    }

    /// Tries the operation at once; what is not done is queued.
    fn run_overlapped(&mut self, descriptor: u64, ov: u64, mut op: Op, count: u64) -> Done {
        // anything waiting before it goes first
        self.poll_overlapped(true);
        let queue = self.winx.ov.queue.clone();
        let waiting = queue.list.lock().iter().any(|p| match (&p.op, &op) {
            (Op::Read { pipe: a, .. }, Op::Read { pipe: b, .. }) => Arc::ptr_eq(a, b),
            (Op::Write { target: a, .. }, Op::Write { target: b, .. }) => Arc::ptr_eq(a, b),
            _ => false,
        });
        let size = if let Op::Write { data, .. } = &op { data.len() as u64 } else { 0 };
        if !waiting && let Some((status, bytes)) = self.advance(&mut op) {
            self.finish_overlapped(ov, status, bytes);
            return self.overlapped_result(status, bytes, count);
        }
        let mut list = queue.list.lock();
        if list.len() >= MAX_PENDING || queue.bytes.load(Ordering::Acquire) + size > MAX_BYTES as u64 {
            drop(list);
            // a write that got part of its data into the pipe reports that part: a retry must not repeat it
            if let Op::Write { done, .. } = &op
                && *done > 0
            {
                let bytes = *done as u32;
                self.finish_overlapped(ov, 0, bytes);
                return self.overlapped_result(0, bytes, count);
            }
            self.finish_overlapped(ov, 0xC000_009A, 0);
            return self.overlapped_fail(NO_RESOURCES);
        }
        list.push(Pending { descriptor, ov, op });
        queue.count.fetch_add(1, Ordering::AcqRel);
        queue.bytes.fetch_add(size, Ordering::AcqRel);
        self.overlapped_fail(IO_PENDING)
    }

    /// A file that is no pipe: done at once, from the offset of the OVERLAPPED.
    fn overlapped_file(&mut self, write: bool, descriptor: u64, args: [u64; 4]) -> Done {
        let [buffer, length, count, ov] = args;
        let Some(file) = self.file(descriptor).filter(|f| !f.dir) else { return self.overlapped_fail(5) };
        let before = file.at();
        let offset = self.peek64(ov + 16);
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
        self.finish_overlapped(ov, status, bytes);
        self.overlapped_result(status, bytes, count)
    }

    /// ConnectNamedPipe(handle, ov) on an overlapped handle, with the instance: queued until a client comes.
    pub(super) fn overlapped_connect(&mut self, handle: u64, instance: Arc<Instance>, ov: u64) -> Done {
        let Some(descriptor) = self.descriptor_of(handle) else { return self.no_such_handle() };
        if !self.accessible(ov, OVERLAPPED_SIZE, true) {
            return self.overlapped_fail(998);
        }
        self.begin_overlapped(ov);
        self.run_overlapped(descriptor, ov, Op::Connect(instance), 0)
    }

    /// Whether the handle was opened for overlapped use and the call has an OVERLAPPED.
    pub(super) fn wants_overlapped(&mut self, handle: u64, ov: u64) -> bool {
        ov != 0 && self.descriptor_of(handle).is_some_and(|d| self.is_overlapped(d))
    }

    /// GetOverlappedResult(Ex)(handle, ov, &count, wait in ms or None for a plain wait flag, alertable).
    fn overlapped_wait(&mut self, ov: u64, count: u64, wait: Option<u64>) -> Done {
        if !self.accessible(ov, OVERLAPPED_SIZE, false) {
            return self.overlapped_fail(998);
        }
        let deadline = wait.and_then(deadline_in);
        loop {
            self.poll_overlapped(true);
            let status = self.peek32(ov);
            if status != PENDING {
                let bytes = self.peek32(ov + 8);
                return self.overlapped_result(status, bytes, count);
            }
            if wait.is_none() {
                return self.overlapped_fail(IO_INCOMPLETE);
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

pub(super) fn call(p: &mut Process, _rsp: u64, name: &str, a: [u64; 4]) -> Done {
    match name {
        // GetOverlappedResult(handle, ov, &count, wait)
        "GetOverlappedResult" => p.overlapped_wait(a[1], a[2], (a[3] & 0xFFFF_FFFF != 0).then_some(0xFFFF_FFFF)),
        // GetOverlappedResultEx(handle, ov, &count, milliseconds, alertable)
        "GetOverlappedResultEx" => p.overlapped_wait(a[1], a[2], Some(a[3])),
        "CancelIo" => match p.descriptor_of(a[0]) {
            Some(descriptor) => {
                p.cancel_overlapped(Some(descriptor), 0);
                Done::Return(1)
            }
            None => p.no_such_handle(),
        },
        // CancelIoEx(handle, ov): only what waits is cancelled; nothing to cancel is ERROR_NOT_FOUND
        "CancelIoEx" => match p.descriptor_of(a[0]) {
            Some(descriptor) => {
                if p.cancel_overlapped(Some(descriptor), a[1]) {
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
