//! Waiting for sockets: select, WSAPoll and WSAWaitForMultipleEvents (what selections tell: notify.rs).

use super::*;

/// `FD_SETSIZE`, the sockets of one `WSAPoll` and the events of one wait.
const SET: u64 = 64;
const POLLED: u64 = 64;
const EVENTS: u64 = 64;
const POLLIN: i16 = 1;
const POLLOUT: i16 = 4;
const POLLERR: i16 = 8;
const POLLHUP: i16 = 0x10;
const WSA_WAIT_TIMEOUT: u64 = 0x102;
const WSA_WAIT_IO_COMPLETION: u64 = 0xC0;

type Answer = Result<u64, (u32, u64)>;

impl Process {
    /// `WSAWaitForMultipleEvents(count, events, all, milliseconds, alertable)`.
    fn wait_events(&mut self, rsp: u64, a: [u64; 4]) -> Result<u64, u32> {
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
        let alertable = self.stack_argument(rsp, 0) & 0xFFFF_FFFF != 0;
        loop {
            self.poll_overlapped(true);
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
            if alertable && self.has_apc() {
                return Ok(WSA_WAIT_IO_COMPLETION);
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

    /// `select(ignored, read, write, except, &{seconds, microseconds})`: exceptional is a socket whose `connect`
    /// failed (there is no out-of-band data).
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
                p.poll_overlapped(true);
                ready[2].clear();
                for &(socket, descriptor) in &wanted[2] {
                    if p.inet_failure(descriptor) != 0 {
                        ready[2].push(socket);
                    }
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
                (ready[0].len() + ready[1].len() + ready[2].len()) as i64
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
        Ok((ready[0].len() + ready[1].len() + ready[2].len()) as u64)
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
            p.poll_overlapped(true);
            for (out, &(socket, asked)) in returned.iter_mut().zip(&entries) {
                // POLLRDNORM 0x100, POLLWRNORM 0x10; POLLERR 1, POLLHUP 2, POLLNVAL 4
                *out = match p.socket_of(socket) {
                    Err(_) => 4,
                    // a `connect` that failed: POLLERR and POLLHUP
                    Ok(descriptor) if p.inet_failure(descriptor) != 0 => 1 | 2,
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
        "WSAWaitForMultipleEvents" => p.wait_events(rsp, a).map_err(failed(0xFFFF_FFFF)),
        _ => return None,
    })
}
