//! Waiting for sockets: select, WSAPoll and the event objects of WSAEventSelect. The events are set when the program
//! asks (WSAWaitForMultipleEvents, WSAEnumNetworkEvents): WaitForSingleObject alone does not see the network.

use super::*;
use crate::process::sock::Stage;

/// `FD_SETSIZE`, the sockets of one `WSAPoll`, the sockets with a selection and the events of one wait.
const SET: u64 = 64;
const POLLED: u64 = 64;
const SELECTIONS: usize = 64;
const EVENTS: u64 = 64;
const POLLIN: i16 = 1;
const POLLOUT: i16 = 4;
const POLLERR: i16 = 8;
const POLLHUP: i16 = 0x10;
const FD_READ: u32 = 1;
const FD_WRITE: u32 = 2;
const FD_ACCEPT: u32 = 8;
const FD_CONNECT: u32 = 0x10;
const FD_CLOSE: u32 = 0x20;
const WSA_WAIT_TIMEOUT: u64 = 0x102;

type Answer = Result<u64, (u32, u64)>;

/// One `WSAEventSelect`.
#[derive(Clone, Copy)]
struct Selection {
    descriptor: u64,
    event: u64,
    mask: u32,
    /// What happened and `WSAEnumNetworkEvents` did not take yet.
    pending: u32,
    /// What was recorded and is not armed again.
    recorded: u32,
}

#[derive(Default)]
pub(super) struct Events {
    list: Vec<Selection>,
}

impl Events {
    pub(super) fn forget(&mut self, descriptor: u64) {
        self.list.retain(|s| s.descriptor != descriptor);
    }

    pub(super) fn selects(&self, descriptor: u64) -> bool {
        self.list.iter().any(|s| s.descriptor == descriptor)
    }

    fn rearm(&mut self, descriptor: u64, bits: u32) {
        if let Some(s) = self.list.iter_mut().find(|s| s.descriptor == descriptor) {
            s.recorded &= !bits;
        }
    }

    pub(super) fn received(&mut self, descriptor: u64) {
        self.rearm(descriptor, FD_READ);
    }

    pub(super) fn accepted(&mut self, descriptor: u64) {
        self.rearm(descriptor, FD_ACCEPT);
    }

    pub(super) fn would_block(&mut self, descriptor: u64) {
        self.rearm(descriptor, FD_WRITE);
    }

    /// The socket `accept` made has the listener's selection.
    pub(super) fn inherit(&mut self, listener: u64, new: u64) {
        let of = self.list.iter().find(|s| s.descriptor == listener).copied();
        if let Some(s) = of.filter(|_| self.list.len() < SELECTIONS) {
            self.list.push(Selection { descriptor: new, pending: 0, recorded: 0, ..s });
        }
    }
}

impl Process {
    /// What a socket is ready for: a socket that is neither connected nor listening is ready for nothing.
    fn ready_for(&mut self, descriptor: u64, events: i16) -> i16 {
        if self.inet_stage(descriptor) == Stage::Idle {
            return 0;
        }
        self.readiness(descriptor as i32, events)
    }

    /// What is true of a socket now, as event bits.
    fn conditions(&mut self, descriptor: u64) -> u32 {
        let stage = self.inet_stage(descriptor);
        let ready = self.ready_for(descriptor, POLLIN | POLLOUT);
        let closed = stage == Stage::Connected && self.inet_peer_closed(descriptor);
        let mut bits = 0;
        if stage == Stage::Listening {
            return if ready & POLLIN != 0 { FD_ACCEPT } else { 0 };
        }
        if stage == Stage::Connected {
            bits |= FD_CONNECT;
        }
        if ready & POLLIN != 0 && (!closed || self.inet_waiting(descriptor) > 0) {
            bits |= FD_READ;
        }
        if ready & POLLOUT != 0 {
            bits |= FD_WRITE;
        }
        bits | if closed { FD_CLOSE } else { 0 }
    }

    /// Records what happened on the selected sockets and sets their events.
    fn poll_selections(&mut self) {
        for i in 0..self.winx.wsa.ready.list.len() {
            let Some(mut s) = self.winx.wsa.ready.list.get(i).copied() else { break };
            if !self.is_inet_socket(s.descriptor) {
                continue;
            }
            let new = self.conditions(s.descriptor) & s.mask & !s.recorded;
            if new == 0 {
                continue;
            }
            (s.pending, s.recorded) = (s.pending | new, s.recorded | new);
            self.winx.wsa.ready.list[i] = s;
            self.set_event(s.event, true);
        }
    }

    fn set_event(&mut self, event: u64, set: bool) -> bool {
        if !matches!(self.object_kind(event), Some(sync::EVENT_MANUAL | sync::EVENT_AUTO)) {
            return false;
        }
        self.word(event, sync::STATE).store(u32::from(set), Ordering::Release);
        if set {
            self.futex_wake(event, u64::MAX);
        }
        true
    }

    /// The address of an event handle as the program passes it.
    fn event_address(&self, value: u64) -> u64 {
        if self.narrow() && value != 0 { BASE + (value & 0xFFFF_FFFF) } else { value }
    }

    /// `WSAEventSelect(socket, event, events)`; the socket is non-blocking from here on.
    fn select_events(&mut self, a: [u64; 4]) -> Result<u64, u32> {
        let descriptor = self.socket_of(a[0])?;
        let mask = a[2] as u32 & (FD_READ | FD_WRITE | FD_ACCEPT | FD_CONNECT | FD_CLOSE);
        self.winx.wsa.ready.forget(descriptor);
        if mask == 0 {
            return Ok(0);
        }
        let event = self.event_address(a[1]);
        if !matches!(self.object_kind(event), Some(sync::EVENT_MANUAL | sync::EVENT_AUTO)) {
            return Err(WSAEINVAL);
        }
        if self.winx.wsa.ready.list.len() >= SELECTIONS {
            return Err(WSAENOBUFS);
        }
        if let Some(file) = self.file(descriptor) {
            file.set_nonblock(true);
        }
        self.winx.wsa.ready.list.push(Selection { descriptor, event, mask, pending: 0, recorded: 0 });
        Ok(0)
    }

    /// `WSAEnumNetworkEvents(socket, event, &{events, errors[10]})`.
    fn network_events(&mut self, a: [u64; 4]) -> Result<u64, u32> {
        let descriptor = self.socket_of(a[0])?;
        if !self.accessible(a[2], 44, true) {
            return Err(WSAEFAULT);
        }
        self.poll_selections();
        let taken = self.winx.wsa.ready.list.iter_mut().find(|s| s.descriptor == descriptor);
        let taken = taken.map_or(0, |s| core::mem::take(&mut s.pending));
        let mut out = [0u8; 44];
        out[..4].copy_from_slice(&taken.to_le_bytes());
        self.copy_out(a[2], &out).map_err(|_| WSAEFAULT)?;
        if a[1] != 0 {
            let event = self.event_address(a[1]);
            self.set_event(event, false);
        }
        Ok(0)
    }

    /// `WSAWaitForMultipleEvents(count, events, all, milliseconds, alertable)`.
    fn wait_events(&mut self, a: [u64; 4]) -> Result<u64, u32> {
        self.started()?;
        let count = a[0] & 0xFFFF_FFFF;
        if count == 0 || count > EVENTS || !self.accessible(a[1], count * self.ptr_size(), false) {
            return Err(WSAEINVAL);
        }
        let events: Vec<u64> = (0..count)
            .map(|i| {
                let value = self.value_at(a[1] + i * self.ptr_size());
                self.event_address(value)
            })
            .collect();
        let deadline = deadline_in(a[3]);
        let all = a[2] as u32 != 0;
        loop {
            self.poll_selections();
            let mut set = Vec::new();
            for &event in &events {
                if !matches!(self.object_kind(event), Some(sync::EVENT_MANUAL | sync::EVENT_AUTO)) {
                    return Err(6); // WSA_INVALID_HANDLE
                }
                set.push(self.word(event, sync::STATE).load(Ordering::Acquire) != 0);
            }
            let first = if all { set.iter().all(|&s| s).then_some(0) } else { set.iter().position(|&s| s) };
            if let Some(index) = first {
                for (&event, _) in events.iter().zip(&set).skip(index).take(if all { events.len() } else { 1 }) {
                    if self.object_kind(event) == Some(sync::EVENT_AUTO) {
                        self.set_event(event, false);
                    }
                }
                return Ok(index as u64);
            }
            if deadline.is_some_and(|d| cpu::ticks() >= d) {
                return Ok(WSA_WAIT_TIMEOUT);
            }
            if self.interrupted() {
                return Err(WSAEINTR);
            }
            self.sleep_unlocked(key(&*self.shared.events));
        }
    }

    /// The sockets of an `fd_set` (a count, then `SOCKET`s), each with its descriptor.
    fn socket_set(&mut self, set: u64) -> Result<Vec<(u64, u64)>, u32> {
        if set == 0 {
            return Ok(Vec::new());
        }
        let size = self.ptr_size();
        if !self.accessible(set, size, true) {
            return Err(WSAEFAULT);
        }
        let count = u64::from(self.peek32(set));
        if count > SET || !self.accessible(set, size + count * size, true) {
            return Err(WSAEFAULT);
        }
        (0..count)
            .map(|i| {
                let socket = self.value_at(set + size + i * size);
                self.socket_of(socket).map(|d| (socket, d))
            })
            .collect()
    }

    /// `select(ignored, read, write, except, &{seconds, microseconds})`: nothing is ever exceptional here.
    fn select_sockets(&mut self, rsp: u64, a: [u64; 4]) -> Result<u64, u32> {
        self.started()?;
        let sets = [a[1], a[2], a[3]];
        let wanted = [self.socket_set(sets[0])?, self.socket_set(sets[1])?, self.socket_set(sets[2])?];
        if wanted.iter().all(Vec::is_empty) {
            return Err(WSAEINVAL);
        }
        let timeout = self.stack_argument(rsp, 0);
        let mut deadline = None;
        let mut immediate = false;
        if timeout != 0 {
            if !self.accessible(timeout, 8, false) {
                return Err(WSAEFAULT);
            }
            let [seconds, micro] = [0, 4].map(|at| self.peek32(timeout + at) as i32);
            if seconds < 0 || micro < 0 {
                return Err(WSAEINVAL);
            }
            let ticks = (seconds as u64).min(3600) * cpu::TIMER_HZ + (micro as u64 * cpu::TIMER_HZ).div_ceil(1_000_000);
            immediate = ticks == 0;
            deadline = Some(cpu::ticks() + ticks);
        }
        let mut ready: [Vec<u64>; 3] = Default::default();
        let descriptors: Vec<u64> = wanted.iter().flatten().map(|w| w.1).collect();
        let found = self.blocking(&descriptors, |p| {
            p.block_until(immediate, deadline, |p| {
                if p.winx.wsa.cancelled(task::current_tid()) {
                    return -88; // ENOTSOCK
                }
                for (i, events) in [POLLIN, POLLOUT].into_iter().enumerate() {
                    ready[i].clear();
                    for &(socket, descriptor) in &wanted[i] {
                        let got = p.ready_for(descriptor, events);
                        if got & (events | POLLHUP | POLLERR) != 0 {
                            ready[i].push(socket);
                        }
                    }
                }
                (ready[0].len() + ready[1].len()) as i64
            })
        });
        if found < 0 {
            return Err(wsa_error(found));
        }
        let size = self.ptr_size();
        for (set, sockets) in sets.into_iter().zip(&ready).filter(|(set, _)| *set != 0) {
            for (i, &socket) in sockets.iter().enumerate() {
                self.put_value(set + size + i as u64 * size, socket);
            }
            self.store_dword(set, sockets.len() as u32);
        }
        Ok((ready[0].len() + ready[1].len()) as u64)
    }

    /// `WSAPoll(&{socket, events, returned}[count], count, milliseconds)`.
    fn poll_sockets(&mut self, a: [u64; 4]) -> Result<u64, u32> {
        self.started()?;
        let (count, size) = (a[1] & 0xFFFF_FFFF, self.ptr_size() * 2);
        if count == 0 || count > POLLED {
            return Err(WSAEINVAL);
        }
        if !self.accessible(a[0], count * size, true) {
            return Err(WSAEFAULT);
        }
        let entries: Vec<(u64, u16)> = (0..count)
            .map(|i| {
                let at = a[0] + i * size;
                let asked = self.peek32(at + size / 2) as u16;
                (self.value_at(at), asked)
            })
            .collect();
        let ms = a[2] as u32 as i32;
        let deadline = (ms >= 0).then(|| cpu::ticks() + (ms as u64 * cpu::TIMER_HZ).div_ceil(1000));
        let mut returned = alloc::vec![0u16; entries.len()];
        let found = self.block_until(ms == 0, deadline, |p| {
            for (out, &(socket, asked)) in returned.iter_mut().zip(&entries) {
                // POLLRDNORM 0x100, POLLWRNORM 0x10; POLLERR 1, POLLHUP 2, POLLNVAL 4
                *out = match p.socket_of(socket) {
                    Err(_) => 4,
                    Ok(descriptor) => {
                        let got = p.ready_for(descriptor, POLLIN | POLLOUT);
                        let mut bits = 0;
                        if got & POLLIN != 0 {
                            bits |= asked & 0x100;
                        }
                        if got & POLLOUT != 0 {
                            bits |= asked & 0x10;
                        }
                        bits | if got & POLLERR != 0 { 1 } else { 0 } | if got & POLLHUP != 0 { 2 } else { 0 }
                    }
                };
            }
            returned.iter().filter(|&&r| r != 0).count() as i64
        });
        if found < 0 {
            return Err(wsa_error(found));
        }
        for (i, bits) in returned.iter().enumerate() {
            let at = a[0] + i as u64 * size + size / 2 + 2;
            self.copy_out(at, &bits.to_le_bytes()).map_err(|_| WSAEFAULT)?;
        }
        Ok(found as u64)
    }

    /// `__WSAFDIsSet(socket, &fd_set)`.
    fn is_in_set(&mut self, socket: u64, set: u64) -> u64 {
        let size = self.ptr_size();
        let count = u64::from(self.peek32(set)).min(SET);
        (0..count).any(|i| self.value_at(set.wrapping_add(size + i * size)) == socket) as u64
    }
}

pub(super) fn call(p: &mut Process, rsp: u64, name: &str, a: [u64; 4]) -> Option<Answer> {
    let failed = |value: u64| move |error: u32| (error, value);
    Some(match name {
        "select" => p.select_sockets(rsp, a).map_err(failed(SOCKET_ERROR)),
        "WSAPoll" => p.poll_sockets(a).map_err(failed(SOCKET_ERROR)),
        "__WSAFDIsSet" => Ok(p.is_in_set(a[0], a[1])),
        "WSACreateEvent" => match p.started() {
            Ok(()) => Ok(p.create_named(0, false, sync::EVENT_MANUAL, 0, 0)),
            Err(e) => Err((e, 0)),
        },
        "WSASetEvent" | "WSAResetEvent" => {
            let event = p.event_address(a[0]);
            if p.set_event(event, name == "WSASetEvent") { Ok(1) } else { Err((6, 0)) }
        }
        "WSACloseEvent" => {
            let event = p.event_address(a[0]);
            p.winx.wsa.ready.list.retain(|s| s.event != event);
            p.close_object(event);
            Ok(1)
        }
        "WSAEventSelect" => p.select_events(a).map_err(failed(SOCKET_ERROR)),
        "WSAEnumNetworkEvents" => p.network_events(a).map_err(failed(SOCKET_ERROR)),
        "WSAWaitForMultipleEvents" => p.wait_events(a).map_err(failed(0xFFFF_FFFF)),
        _ => return None,
    })
}
