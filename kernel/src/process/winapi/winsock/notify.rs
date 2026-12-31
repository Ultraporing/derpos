//! What a program is told without asking: the event objects of `WSAEventSelect` and the window messages of
//! `WSAAsyncSelect`. There is no interrupt that would do it: the selected sockets are looked at by whatever of the
//! program runs (every call once per tick, the wait functions and `GetMessage` while they wait).

use super::*;
use crate::process::sock::Stage;
use core::sync::atomic::AtomicUsize;

/// The sockets with a selection.
const SELECTIONS: usize = 64;
const POLLIN: i16 = 1;
const POLLOUT: i16 = 4;
pub(super) const FD_READ: u32 = 1;
pub(super) const FD_WRITE: u32 = 2;
pub(super) const FD_ACCEPT: u32 = 8;
pub(super) const FD_CONNECT: u32 = 0x10;
pub(super) const FD_CLOSE: u32 = 0x20;
/// The bits there are, and so the errors that are kept (`iErrorCode`, by bit number).
const BITS: usize = 6;
const WSAECONNRESET: u32 = 10054;

type Answer = Result<u64, (u32, u64)>;

#[derive(Clone, Copy)]
enum Notice {
    Event(u64),
    /// `WSAAsyncSelect`: `socket` is the message's wparam, as the program passed it.
    Window {
        window: u32,
        message: u32,
        socket: u64,
    },
}

/// One `WSAEventSelect` or `WSAAsyncSelect`.
#[derive(Clone, Copy)]
struct Selection {
    descriptor: u64,
    notice: Notice,
    mask: u32,
    /// What happened and `WSAEnumNetworkEvents` did not take yet, with the errors.
    pending: u32,
    errors: [u32; BITS],
    /// What was told and is not armed again.
    recorded: u32,
}

#[derive(Default)]
pub(in super::super) struct Events {
    list: Vec<Selection>,
    /// The length of the list, for the waits that run without the process lock.
    count: AtomicUsize,
    /// The tick of the last look by a call that did not wait.
    last: AtomicU64,
}

impl Events {
    fn counted(&mut self) {
        self.count.store(self.list.len(), Ordering::Release);
    }

    /// Is there a socket to look at?
    pub(in super::super) fn watching(&self) -> bool {
        self.count.load(Ordering::Acquire) != 0
    }

    pub(super) fn forget(&mut self, descriptor: u64) {
        self.list.retain(|s| s.descriptor != descriptor);
        self.counted();
    }

    pub(super) fn forget_event(&mut self, event: u64) {
        self.list.retain(|s| !matches!(s.notice, Notice::Event(e) if e == event));
        self.counted();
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

    pub(super) fn connecting(&mut self, descriptor: u64) {
        self.rearm(descriptor, FD_CONNECT);
    }

    /// The socket `accept` made has the listener's selection. It was connected from the start: no `FD_CONNECT`.
    pub(super) fn inherit(&mut self, listener: u64, new: u64, socket: u64) {
        let of = self.list.iter().find(|s| s.descriptor == listener).copied();
        if let Some(mut s) = of.filter(|_| self.list.len() < SELECTIONS) {
            if let Notice::Window { socket: of_new, .. } = &mut s.notice {
                *of_new = socket;
            }
            self.list.push(Selection { descriptor: new, pending: 0, recorded: FD_CONNECT, ..s });
            self.counted();
        }
    }
}

impl Process {
    /// What a socket is ready for: a socket that is neither connected nor listening is ready for nothing.
    pub(super) fn ready_for(&mut self, descriptor: u64, events: i16) -> i16 {
        if self.inet_stage(descriptor) == Stage::Idle {
            return 0;
        }
        self.readiness(descriptor as i32, events)
    }

    /// What is true of a socket now, as event bits with their errors.
    fn conditions(&mut self, descriptor: u64) -> (u32, [u32; BITS]) {
        let mut errors = [0u32; BITS];
        let failure = self.inet_failure(descriptor);
        let stage = self.inet_stage(descriptor);
        if failure != 0 && stage == Stage::Idle {
            errors[FD_CONNECT.trailing_zeros() as usize] = wsa_error(failure);
            return (FD_CONNECT, errors);
        }
        let ready = self.ready_for(descriptor, POLLIN | POLLOUT);
        if stage == Stage::Listening {
            return (if ready & POLLIN != 0 { FD_ACCEPT } else { 0 }, errors);
        }
        let closed = stage == Stage::Connected && self.inet_peer_closed(descriptor);
        let mut bits = if stage == Stage::Connected { FD_CONNECT } else { 0 };
        if ready & POLLIN != 0 && (!closed || self.inet_waiting(descriptor) > 0) {
            bits |= FD_READ;
        }
        if ready & POLLOUT != 0 {
            bits |= FD_WRITE;
        }
        if closed {
            bits |= FD_CLOSE;
            if self.inet_was_reset(descriptor) {
                errors[FD_CLOSE.trailing_zeros() as usize] = WSAECONNRESET;
            }
        }
        (bits, errors)
    }

    /// Tells what happened on the selected sockets. Under the process lock.
    fn poll_selections(&mut self) {
        let mut i = 0;
        while let Some(mut s) = self.winx.wsa.ready.list.get(i).copied() {
            i += 1;
            if let Notice::Window { window, .. } = s.notice
                && crate::gui::native::owner(window) != Some(self.id)
            {
                // the window is gone, and the selection with it
                i -= 1;
                self.winx.wsa.ready.list.remove(i);
                self.winx.wsa.ready.counted();
                continue;
            }
            if !self.is_inet_socket(s.descriptor) {
                continue;
            }
            let (bits, errors) = self.conditions(s.descriptor);
            let new = bits & s.mask & !s.recorded;
            if new == 0 {
                continue;
            }
            for bit in (0..BITS).filter(|&bit| new >> bit & 1 != 0) {
                s.errors[bit] = errors[bit];
                match s.notice {
                    Notice::Event(_) => s.pending |= 1 << bit,
                    Notice::Window { window, message, socket } => {
                        // WSAMAKESELECTREPLY(event, error); a full queue is tried again later
                        let lparam = 1 << bit | u64::from(errors[bit]) << 16;
                        if !crate::gui::native::post_if_room(window, message, socket, lparam) {
                            continue;
                        }
                    }
                }
                s.recorded |= 1 << bit;
            }
            self.winx.wsa.ready.list[i - 1] = s;
            if let Notice::Event(event) = s.notice {
                self.set_event(event, true);
            }
        }
    }

    /// Looks at the selected sockets: `force` is false for the calls that come all the time, which do so at most once
    /// per tick. A thread that waits without the process lock takes it for this, if it is free.
    pub(in super::super) fn poll_winsock(&mut self, force: bool) {
        if !self.winx.wsa.ready.watching() {
            return;
        }
        let now = cpu::ticks();
        if force || self.winx.wsa.ready.last.swap(now, Ordering::AcqRel) != now {
            self.with_own(Self::poll_selections);
        }
    }

    pub(super) fn set_event(&mut self, event: u64, set: bool) -> bool {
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
    pub(super) fn event_address(&self, value: u64) -> u64 {
        if self.narrow() && value != 0 { BASE + (value & 0xFFFF_FFFF) } else { value }
    }

    /// Replaces the socket's selection (mask 0: none); the socket is non-blocking from here on.
    fn select_for(&mut self, descriptor: u64, notice: Notice, mask: u64) -> Result<(), u32> {
        let mask = mask as u32 & (FD_READ | FD_WRITE | FD_ACCEPT | FD_CONNECT | FD_CLOSE);
        self.winx.wsa.ready.forget(descriptor);
        if mask == 0 {
            return Ok(());
        }
        if self.winx.wsa.ready.list.len() >= SELECTIONS {
            return Err(WSAENOBUFS);
        }
        if let Some(file) = self.file(descriptor) {
            file.set_nonblock(true);
        }
        // a connection that was there before is no news
        let connected = self.inet_stage(descriptor) == Stage::Connected;
        let recorded = if connected { FD_CONNECT } else { 0 };
        let selection = Selection { descriptor, notice, mask, pending: 0, errors: [0; BITS], recorded };
        self.winx.wsa.ready.list.push(selection);
        self.winx.wsa.ready.counted();
        Ok(())
    }

    /// `WSAEventSelect(socket, event, events)`.
    fn select_events(&mut self, a: [u64; 4]) -> Result<u64, u32> {
        let descriptor = self.socket_of(a[0])?;
        let event = self.event_address(a[1]);
        if a[2] as u32 != 0 && !matches!(self.object_kind(event), Some(sync::EVENT_MANUAL | sync::EVENT_AUTO)) {
            return Err(WSAEINVAL);
        }
        self.select_for(descriptor, Notice::Event(event), a[2]).map(|()| 0)
    }

    /// `WSAAsyncSelect(socket, window, message, events)`.
    fn select_messages(&mut self, a: [u64; 4]) -> Result<u64, u32> {
        let descriptor = self.socket_of(a[0])?;
        let window = window_of(self, a[1]).ok_or(WSAEINVAL)?;
        let notice = Notice::Window { window, message: a[2] as u32, socket: a[0] };
        self.select_for(descriptor, notice, a[3])?;
        self.poll_winsock(true);
        Ok(0)
    }

    /// `WSAEnumNetworkEvents(socket, event, &{events, errors[10]})`.
    fn network_events(&mut self, a: [u64; 4]) -> Result<u64, u32> {
        let descriptor = self.socket_of(a[0])?;
        if !self.accessible(a[2], 44, true) {
            return Err(WSAEFAULT);
        }
        self.poll_winsock(true);
        let mut out = [0u8; 44];
        if let Some(s) = self.winx.wsa.ready.list.iter_mut().find(|s| s.descriptor == descriptor) {
            let taken = core::mem::take(&mut s.pending);
            out[..4].copy_from_slice(&taken.to_le_bytes());
            for bit in (0..BITS).filter(|&bit| taken >> bit & 1 != 0) {
                out[4 + bit * 4..8 + bit * 4].copy_from_slice(&s.errors[bit].to_le_bytes());
            }
        }
        self.copy_out(a[2], &out).map_err(|_| WSAEFAULT)?;
        if a[1] != 0 {
            let event = self.event_address(a[1]);
            self.set_event(event, false);
        }
        Ok(0)
    }
}

pub(super) fn call(p: &mut Process, name: &str, a: [u64; 4]) -> Option<Answer> {
    let failed = |value: u64| move |error: u32| (error, value);
    Some(match name {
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
            p.winx.wsa.ready.forget_event(event);
            p.close_object(event);
            Ok(1)
        }
        "WSAEventSelect" => p.select_events(a).map_err(failed(SOCKET_ERROR)),
        "WSAAsyncSelect" => p.select_messages(a).map_err(failed(SOCKET_ERROR)),
        "WSAEnumNetworkEvents" => p.network_events(a).map_err(failed(SOCKET_ERROR)),
        _ => return None,
    })
}
