//! I/O completion ports: CreateIoCompletionPort, GetQueuedCompletionStatus(Ex), PostQueuedCompletionStatus and
//! SetFileCompletionNotificationModes.
//!
//! A port is an object of `sync.rs` (its state word is the number of packets, which the waiting threads sleep on), but
//! what counts is the kernel's own list: a forged handle is no port. Overlapped operations (overlapped.rs) on a file
//! that belongs to a port leave a packet when they end. The number of threads a port may let run at once is ignored:
//! whoever waits gets a packet.

use super::ioops::error_of;
use super::overlapped::NO_RESOURCES;
use super::sync::{COMPLETION_PORT, STATE, WAIT_IO_COMPLETION, WAIT_TIMEOUT};
use super::*;
use crate::sync::Mutex;
use alloc::collections::VecDeque;

/// The most ports and packets of a program: it decides the numbers, the kernel holds the lists.
const PORT_LIMIT: usize = 64;
const PACKET_LIMIT: usize = 16 * 1024;
const ENTRY_LIMIT: u64 = 1024;
const SKIP_ON_SUCCESS: u64 = 1;
const SKIP_EVENT: u64 = 2;
const ABANDONED_WAIT: u32 = 735;

struct Packet {
    key: u64,
    ov: u64,
    status: u32,
    bytes: u32,
}

#[derive(Default)]
struct Waiting {
    packets: VecDeque<Packet>,
    closed: bool,
}

struct Port {
    handle: u64,
    waiting: Mutex<Waiting>,
}

/// A file that belongs to a port.
struct Member {
    descriptor: u64,
    port: Arc<Port>,
    key: u64,
}

#[derive(Default)]
pub(super) struct Ports {
    open: Vec<Arc<Port>>,
    members: Vec<Member>,
}

impl Ports {
    fn member(&self, descriptor: u64) -> Option<(Arc<Port>, u64)> {
        self.members.iter().find(|m| m.descriptor == descriptor).map(|m| (m.port.clone(), m.key))
    }
}

impl Process {
    fn port_of(&self, handle: u64) -> Option<Arc<Port>> {
        self.winx.ov.queue.ports.lock().open.iter().find(|p| p.handle == handle).cloned()
    }

    fn port_member(&self, descriptor: u64) -> Option<(Arc<Port>, u64)> {
        self.winx.ov.queue.ports.lock().member(descriptor)
    }

    pub(super) fn has_port(&self, descriptor: u64) -> bool {
        self.port_member(descriptor).is_some()
    }

    /// The word the threads sleep on says how many packets there are.
    fn show_packets(&mut self, port: &Port, count: usize) {
        if self.object_kind(port.handle) == Some(COMPLETION_PORT) {
            self.word(port.handle, STATE).store(count as u32, Ordering::Release);
        }
    }

    fn post(&mut self, port: &Port, packet: Packet) {
        {
            let mut waiting = port.waiting.lock();
            if waiting.closed {
                return;
            }
            waiting.packets.push_back(packet);
            self.show_packets(port, waiting.packets.len());
        }
        self.futex_wake(port.handle, 1);
    }

    /// Whether the port of a file (if it has one) takes another packet: an operation must not end unheard.
    pub(super) fn room_in_port(&self, descriptor: u64) -> Result<(), u32> {
        let full = self.port_member(descriptor).is_some_and(|(p, _)| p.waiting.lock().packets.len() >= PACKET_LIMIT);
        if full { Err(NO_RESOURCES) } else { Ok(()) }
    }

    /// An operation on the file ended; `at_once`: in the call that started it.
    pub(super) fn tell_port(&mut self, descriptor: u64, ov: u64, (status, bytes): (u32, u32), at_once: bool) {
        if at_once && status == 0 && self.winx.ov.quiet & slot_bit(descriptor) != 0 {
            return;
        }
        if let Some((port, key)) = self.port_member(descriptor) {
            let ov = self.program_pointer(ov);
            self.post(&port, Packet { key, ov, status, bytes });
        }
    }

    /// The threads that wait at the port of a file look again: an operation is under way now.
    pub(super) fn wake_port(&self, descriptor: u64) {
        if let Some((port, _)) = self.port_member(descriptor) {
            self.futex_wake(port.handle, u64::MAX);
        }
    }

    /// The file is closed: it belongs to no port any more.
    pub(super) fn leave_port(&mut self, descriptor: u64) {
        self.winx.ov.queue.ports.lock().members.retain(|m| m.descriptor != descriptor);
        self.winx.ov.quiet &= !slot_bit(descriptor);
    }

    /// A duplicate of a file handle belongs to the same port.
    pub(super) fn share_port(&mut self, from: u64, to: u64) {
        self.leave_port(to);
        if self.winx.ov.quiet & slot_bit(from) != 0 {
            self.winx.ov.quiet |= slot_bit(to);
        }
        if let Some((port, key)) = self.port_member(from) {
            self.winx.ov.queue.ports.lock().members.push(Member { descriptor: to, port, key });
        }
    }

    /// The last handle of a port was closed: whoever waits there is told, and the packets are gone.
    pub(super) fn port_closed(&mut self, handle: u64) {
        let Some(port) = self.port_of(handle) else { return };
        {
            let mut ports = self.winx.ov.queue.ports.lock();
            ports.open.retain(|p| p.handle != handle);
            ports.members.retain(|m| m.port.handle != handle);
        }
        {
            let mut waiting = port.waiting.lock();
            *waiting = Waiting { packets: VecDeque::new(), closed: true };
        }
        self.show_packets(&port, 1); // not what the sleeping threads saw
        self.futex_wake(handle, u64::MAX);
    }

    fn new_port(&mut self) -> Result<Arc<Port>, u32> {
        if self.winx.ov.queue.ports.lock().open.len() >= PORT_LIMIT {
            return Err(NO_RESOURCES);
        }
        let handle = self.new_object(COMPLETION_PORT, 0, 0);
        if handle == 0 {
            return Err(8);
        }
        let port = Arc::new(Port { handle, waiting: Mutex::new(Waiting::default()) });
        self.winx.ov.queue.ports.lock().open.push(port.clone());
        Ok(port)
    }

    /// CreateIoCompletionPort(file or -1, port or 0, key, threads)
    fn create_port(&mut self, [file, existing, key, _]: [u64; 4]) -> Result<u64, u32> {
        if file == INVALID_HANDLE as u64 {
            return if existing == 0 { self.new_port().map(|p| p.handle) } else { Err(87) };
        }
        let descriptor = self.descriptor_of(file).ok_or(6u32)?;
        let known = if existing == 0 { None } else { Some(self.port_of(existing).ok_or(6u32)?) };
        // only files for overlapped use, and each belongs to one port for good
        if !self.is_overlapped(descriptor) || self.has_port(descriptor) {
            return Err(87);
        }
        let port = match known {
            Some(port) => port,
            None => self.new_port()?,
        };
        let handle = port.handle;
        self.winx.ov.queue.ports.lock().members.push(Member { descriptor, port, key });
        Ok(handle)
    }

    /// Waits for packets and takes up to `room` of them. Without the process lock.
    fn take_packets(&mut self, handle: u64, room: usize, ms: u64, alertable: bool) -> Result<Vec<Packet>, u32> {
        let port = self.port_of(handle).ok_or(6u32)?;
        let deadline = deadline_in(ms);
        loop {
            self.poll_overlapped(true); // operations of this program end while it waits
            if self.object_kind(handle) != Some(COMPLETION_PORT) {
                return Err(ABANDONED_WAIT);
            }
            let seen = self.word(handle, STATE).load(Ordering::Acquire);
            {
                let mut waiting = port.waiting.lock();
                if waiting.closed {
                    return Err(ABANDONED_WAIT);
                }
                if !waiting.packets.is_empty() {
                    let count = waiting.packets.len().min(room);
                    let taken = waiting.packets.drain(..count).collect();
                    self.show_packets(&port, waiting.packets.len());
                    return Ok(taken);
                }
            }
            if alertable && self.has_apc() {
                return Err(WAIT_IO_COMPLETION as u32);
            }
            let now = cpu::ticks();
            if deadline.is_some_and(|d| now >= d) {
                return Err(WAIT_TIMEOUT as u32);
            }
            // operations and routines come without a wake; else a look once a second is only a safeguard, in case the
            // port was closed and its block used again just before the sleep
            let nap = if alertable || self.polling() { 1 } else { cpu::TIMER_HZ };
            let until = deadline.unwrap_or(u64::MAX).min(now + nap);
            if self.futex_wait_until(handle, seen as u64, Some(until)) == EINTR || self.interrupted() {
                return Err(995);
            }
        }
    }

    /// GetQueuedCompletionStatus(port, &bytes, &key, &overlapped, milliseconds)
    fn next_packet(&mut self, [port, bytes, key, ov]: [u64; 4], ms: u64) -> Done {
        let width = self.ptr_size();
        if !self.accessible(bytes, 4, true) || !self.accessible(key, width, true) || !self.accessible(ov, width, true) {
            return self.overlapped_fail(998);
        }
        let taken = self.take_packets(port, 1, ms, false);
        let packet = match taken.map(|list| list.into_iter().next()) {
            Ok(Some(packet)) => packet,
            Ok(None) => return self.overlapped_fail(WAIT_TIMEOUT as u32),
            Err(error) => {
                self.put_value(ov, 0); // no packet, as opposed to one of an operation that failed
                return self.overlapped_fail(error);
            }
        };
        self.store_dword(bytes, packet.bytes);
        self.put_value(key, packet.key);
        self.put_value(ov, packet.ov);
        if packet.status == 0 { Done::Return(1) } else { self.overlapped_fail(error_of(packet.status)) }
    }

    /// GetQueuedCompletionStatusEx(port, entries, count, &removed, milliseconds, alertable)
    fn next_packets(&mut self, rsp: u64, [port, entries, count, removed]: [u64; 4]) -> Done {
        let (ms, alertable) = (self.stack_argument(rsp, 0), self.stack_argument(rsp, 1) & 0xFFFF_FFFF != 0);
        let count = (count & 0xFFFF_FFFF).min(ENTRY_LIMIT);
        if count == 0 {
            return self.overlapped_fail(87);
        }
        // OVERLAPPED_ENTRY: key, overlapped, status, bytes
        let width = self.ptr_size();
        let size = 4 * width;
        if !self.accessible(entries, count * size, true) || !self.accessible(removed, 4, true) {
            return self.overlapped_fail(998);
        }
        match self.take_packets(port, count as usize, ms, alertable) {
            Ok(packets) => {
                for (at, packet) in (entries..).step_by(size as usize).zip(&packets) {
                    self.put_value(at, packet.key);
                    self.put_value(at + width, packet.ov);
                    self.put_value(at + 2 * width, packet.status as u64);
                    self.store_dword(at + 3 * width, packet.bytes);
                }
                self.store_dword(removed, packets.len() as u32);
                Done::Return(1)
            }
            Err(error) => {
                self.store_dword(removed, 0);
                let ran = if error == WAIT_IO_COMPLETION as u32 { self.run_apcs(rsp, 0) } else { None };
                ran.unwrap_or_else(|| self.overlapped_fail(error))
            }
        }
    }

    /// PostQueuedCompletionStatus(port, bytes, key, overlapped): the program's own packet, passed on as it is.
    fn post_packet(&mut self, [handle, bytes, key, ov]: [u64; 4]) -> Result<u64, u32> {
        let port = self.port_of(handle).ok_or(6u32)?;
        if port.waiting.lock().packets.len() >= PACKET_LIMIT {
            return Err(NO_RESOURCES);
        }
        self.post(&port, Packet { key, ov, status: 0, bytes: bytes as u32 });
        Ok(1)
    }

    /// SetFileCompletionNotificationModes(file, flags): no packet for what succeeds at once.
    fn set_notification(&mut self, file: u64, flags: u64) -> Result<u64, u32> {
        let descriptor = self.descriptor_of(file).ok_or(6u32)?;
        let flags = flags & 0xFF;
        if flags & !(SKIP_ON_SUCCESS | SKIP_EVENT) != 0 || !self.is_overlapped(descriptor) {
            return Err(87);
        }
        if flags & SKIP_ON_SUCCESS != 0 {
            self.winx.ov.quiet |= slot_bit(descriptor);
        }
        Ok(1)
    }
}

/// The bit of an open file in the masks of `Overlapped`.
fn slot_bit(descriptor: u64) -> u64 {
    descriptor.checked_sub(3).filter(|&s| s < 64).map_or(0, |s| 1 << s)
}

pub(super) fn call(p: &mut Process, rsp: u64, name: &str, a: [u64; 4]) -> Done {
    let result = match name {
        "CreateIoCompletionPort" => p.create_port(a),
        "GetQueuedCompletionStatus" => {
            let ms = p.stack_argument(rsp, 0);
            return p.next_packet(a, ms);
        }
        "GetQueuedCompletionStatusEx" => return p.next_packets(rsp, a),
        "PostQueuedCompletionStatus" => p.post_packet(a),
        "SetFileCompletionNotificationModes" => p.set_notification(a[0], a[1]),
        _ => return Done::Next,
    };
    match result {
        Ok(value) => Done::Return(value),
        Err(error) => p.overlapped_fail(error),
    }
}
