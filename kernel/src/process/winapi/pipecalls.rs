//! A request and its answer in one call: TransactNamedPipe and CallNamedPipe.

use super::ioops::{Op, PIPE_BUSY, PIPE_STATE, READ_MODE, error_of};
use super::overlapped::Call;
use super::*;
use crate::process::named;
use core::sync::atomic::Ordering;

const GENERIC_READ_WRITE: u64 = 0xC000_0000;
const ALL_BUSY: u32 = 231;
const TIMEOUT: u32 = 121;

/// The buffers of a transaction: the request and its size, the answer and its room.
struct Buffers {
    request: u64,
    request_size: u64,
    answer: u64,
    room: u64,
}

impl Process {
    /// Why the pipe cannot do a transaction now (a status), if it cannot.
    fn transaction_refused(&self, end: &PipeEnd) -> Option<u32> {
        let no_partner = end.instance.as_ref().is_some_and(|i| i.state_error().is_some())
            || end.pipe.writers.load(Ordering::Acquire) == 0;
        if end.out.is_none() || no_partner {
            Some(PIPE_STATE)
        } else if !end.message_read.load(Ordering::Relaxed) {
            Some(READ_MODE)
        } else if !end.pipe.bytes.lock().is_empty() {
            Some(PIPE_BUSY) // an answer nobody has read
        } else {
            None
        }
    }

    fn transaction(&mut self, end: &PipeEnd, buffers: &Buffers) -> Result<Op, u32> {
        let writing = self.writing(end, buffers.request, buffers.request_size)?;
        let reading = self.reading(end, buffers.answer, buffers.room)?;
        Ok(Op::Transact(writing, reading))
    }

    /// The transaction, waiting for the answer. The process lock is given up while it waits; a pipe that never waits
    /// (PIPE_NOWAIT) does so here, as on Windows.
    fn transact(&mut self, end: &PipeEnd, buffers: &Buffers, count: u64) -> Result<(), u32> {
        if let Some(status) = self.transaction_refused(end) {
            return Err(error_of(status));
        }
        let mut op = self.transaction(end, buffers)?;
        loop {
            if let Some((status, bytes)) = self.advance(&mut op) {
                self.store_dword(count, bytes);
                return if status == 0 { Ok(()) } else { Err(error_of(status)) };
            }
            if self.interrupted() {
                return Err(995);
            }
            self.sleep_unlocked(key(&*end.pipe));
        }
    }

    /// TransactNamedPipe(handle, in, in size, out, out size, &read, overlapped)
    fn transact_named_pipe(&mut self, rsp: u64, a: [u64; 4]) -> Done {
        let [room, count, ov] = [0, 1, 2].map(|n| self.stack_argument(rsp, n));
        let buffers =
            Buffers { request: a[1], request_size: a[2] & 0xFFFF_FFFF, answer: a[3], room: room & 0xFFFF_FFFF };
        let Some(descriptor) = self.descriptor_of(a[0]) else { return self.no_such_handle() };
        let Some(end) = self.file(descriptor).and_then(|f| f.pipe.clone()) else { return self.no_such_handle() };
        if !self.wants_overlapped(a[0], ov) {
            return self.answered(|p| p.transact(&end, &buffers, count));
        }
        let call = Call { descriptor, ov, count, routine: 0, wsa: false };
        if let Err(error) = self.may_start(&call) {
            return self.overlapped_fail(error);
        }
        let op = match self.transaction_refused(&end) {
            Some(status) => Err(status),
            None => match self.transaction(&end, &buffers) {
                Ok(op) => Ok(op),
                Err(error) => return self.overlapped_fail(error),
            },
        };
        self.run_transaction(&call, op)
    }

    /// CallNamedPipe(name, in, in size, out, out size, &read, milliseconds): connect, one transaction, close.
    fn call_named_pipe(&mut self, rsp: u64, name: Option<String>, a: [u64; 4]) -> Result<(), u32> {
        let [room, count, ms] = [0, 1, 2].map(|n| self.stack_argument(rsp, n));
        let buffers =
            Buffers { request: a[1], request_size: a[2] & 0xFFFF_FFFF, answer: a[3], room: room & 0xFFFF_FFFF };
        let name = name.as_deref().and_then(named::short_name).ok_or(2u32)?;
        let deadline = self.pipe_deadline(ms);
        let instance = loop {
            let claimed = self.shared.named.lock().claim(&name);
            match claimed {
                Ok(instance) => break instance,
                Err(ALL_BUSY) => {
                    self.await_instance(&name, deadline).map_err(|e| if e == TIMEOUT { 231 } else { e })?
                }
                Err(error) => return Err(error),
            }
        };
        let end = self.client_end(&instance, GENERIC_READ_WRITE)?;
        task::wake(key(&*instance)); // the server's ConnectNamedPipe
        if !end.pipe.is_message() {
            return Err(87);
        }
        end.message_read.store(true, Ordering::Relaxed);
        self.transact(&end, &buffers, count)
    }

    fn answered(&mut self, work: impl FnOnce(&mut Self) -> Result<(), u32>) -> Done {
        match work(self) {
            Ok(()) => Done::Return(1),
            Err(error) => self.overlapped_fail(error),
        }
    }
}

pub(super) fn call(p: &mut Process, rsp: u64, name: &str, a: [u64; 4]) -> Done {
    match name {
        "TransactNamedPipe" => p.transact_named_pipe(rsp, a),
        "CallNamedPipeA" | "CallNamedPipeW" => {
            let pipe = if name == "CallNamedPipeW" { p.wide(a[0], 300) } else { p.path(a[0]) };
            p.answered(|p| p.call_named_pipe(rsp, pipe, a))
        }
        _ => Done::Next,
    }
}
