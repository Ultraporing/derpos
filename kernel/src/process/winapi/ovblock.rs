//! The OVERLAPPED itself: reading and writing its fields, and what starting and ending an operation does with it
//! (the event, the completion port, the routine). The queue is in `overlapped.rs`.

use super::apc::{Apc, Target};
use super::ioops::*;
use super::overlapped::{Call, PENDING};
use super::sync::{EVENT_AUTO, EVENT_MANUAL};
use super::winsock::overlapped::socket_error;
use super::*;
use core::sync::atomic::Ordering;

impl Process {
    /// The event of an OVERLAPPED, if it has one. Bit 0 of the handle says that no completion port is told.
    pub(super) fn event_of(&mut self, ov: u64) -> Option<u64> {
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
                        // Winsock's routines get the flags: a datagram that did not fit
                        if wsa && status == OVERFLOW { 0x8000 } else { 0 },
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
    pub(super) fn finish_now(&mut self, call: &Call, status: u32, bytes: u32) -> Done {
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
}
