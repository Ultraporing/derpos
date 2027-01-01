//! The send side of a TCP connection. Each connection owns its unacknowledged data: a send copies into the buffer and
//! is done; the stack sends it, sends it again and gives up without acknowledgements, whether or not the program looks
//! (a thread of its own does while there is something to move). The FIN of `shutdown` and `close` follows the data.

use super::*;
use alloc::collections::VecDeque;

/// Without acknowledgement of anything new, sent again after 500 ms, then twice as long each time, at most 8 s.
const FIRST_MS: u64 = 500;
const TRIES: u8 = 6;
/// How long a connection that nobody has may go on sending what it holds.
const LINGER_MS: u64 = 60_000;

/// Where the FIN stands.
#[derive(Clone, Copy, PartialEq, Default)]
pub(super) enum Fin {
    #[default]
    Open,
    /// It follows what is in the buffer.
    Asked,
    Sent,
    Acked,
}

#[derive(Default)]
pub(super) struct Sending {
    /// What the peer has not acknowledged: its first byte is number `una`.
    buffer: VecDeque<u8>,
    /// Bytes of it that are on the way.
    sent: usize,
    pub(super) fin: Fin,
    /// When what is on the way is sent again, and how often it was.
    again: Option<cpu::Deadline>,
    tries: u8,
    /// Set when the socket is gone: the connection is forgotten once all is sent, or then.
    closing: Option<cpu::Deadline>,
}

impl Sending {
    fn busy(&self) -> bool {
        !self.buffer.is_empty() || matches!(self.fin, Fin::Asked | Fin::Sent)
    }
}

/// The most connections of the stack at a time: by the machine's memory, 8 to 64.
pub(super) fn connections() -> usize {
    (crate::mem::stats().1 / (16 << 20)).clamp(8, 64)
}

/// The most a connection buffers: by the machine's memory, 64 to 512 KiB.
fn limit() -> usize {
    (crate::mem::stats().1 / 4096).clamp(64 << 10, 512 << 10)
}

impl Conn {
    pub(super) fn closing(&self) -> bool {
        self.tx.closing.is_some()
    }

    /// Whether it may go to make room: nobody has it, and it holds nothing that still has to arrive.
    fn evictable(&self) -> bool {
        self.closing() && self.tx.buffer.is_empty()
    }

    /// Takes in a segment's data. A connection that nobody has acknowledges it and keeps none.
    pub(super) fn take_in(&mut self, seq: u32, data: &[u8]) {
        if self.buffer.len() < 1 << 20 {
            self.reasm.input(&mut self.ack, seq, data, &mut self.buffer);
        }
        if self.closing() {
            self.buffer = Vec::new();
        }
    }

    /// The acknowledgement `ack`, already known to fit (`una` to `seq`); `window` as the segment says.
    pub(super) fn acknowledged(&mut self, ack: u32, window: u32) {
        let n = ack.wrapping_sub(self.una) as usize;
        if n > self.seq.wrapping_sub(self.una) as usize {
            return;
        }
        let tx = &mut self.tx;
        // a peer that has no room but answers is there: that is no reason to give up
        if window == 0 {
            tx.tries = 0;
        }
        if n == 0 {
            return;
        }
        let data = n.min(tx.buffer.len());
        tx.buffer.drain(..data);
        // the time a closed connection has is for a peer that takes nothing
        if data > 0 && tx.closing.is_some() {
            tx.closing = Some(cpu::Deadline::after_ms(LINGER_MS));
        }
        tx.sent = tx.sent.saturating_sub(data);
        // the one number beyond the data is the FIN's
        if n > data && tx.fin != Fin::Open {
            tx.fin = Fin::Acked;
        }
        self.una = ack;
        tx.tries = 0;
        tx.again = Some(cpu::Deadline::after_ms(FIRST_MS));
    }
}

impl Net {
    /// Sends what may go now, and again what was not acknowledged in time.
    fn drive(&mut self, at: usize) {
        let c = &mut self.conns[at];
        if c.state != 2 || !c.tx.busy() {
            return;
        }
        let flying = c.tx.sent > 0 || c.tx.fin == Fin::Sent;
        if flying && c.tx.again.as_ref().is_some_and(cpu::Deadline::expired) {
            c.tx.tries += 1;
            if c.tx.tries > TRIES {
                c.state = 0; // as reset: what is left is lost, and the program is told at its next call
                c.tx.buffer = VecDeque::new();
                return;
            }
            // go back N
            c.tx.sent = 0;
            if c.tx.fin == Fin::Sent {
                c.tx.fin = Fin::Asked;
            }
            c.tx.again = Some(cpu::Deadline::after_ms((FIRST_MS << c.tx.tries).min(8000)));
        }
        // at least one byte, even if the peer announced no room: a window probe
        let limit = (c.window as usize).min(MAX_IN_FLIGHT).max(1);
        loop {
            let c = &mut self.conns[at];
            let n = c.mss.min(c.tx.buffer.len() - c.tx.sent).min(limit.saturating_sub(c.tx.sent));
            if n == 0 {
                break;
            }
            let chunk: Vec<u8> = c.tx.buffer.range(c.tx.sent..c.tx.sent + n).copied().collect();
            if c.tx.sent == 0 && c.tx.tries == 0 {
                c.tx.again = Some(cpu::Deadline::after_ms(FIRST_MS));
            }
            let number = c.una.wrapping_add(c.tx.sent as u32);
            c.tx.sent += n;
            self.numbered(at, number, 0x18, &chunk); // push, ack
        }
        let c = &mut self.conns[at];
        if c.tx.fin == Fin::Asked && c.tx.sent == c.tx.buffer.len() {
            c.tx.fin = Fin::Sent;
            if c.tx.sent == 0 && c.tx.tries == 0 {
                c.tx.again = Some(cpu::Deadline::after_ms(FIRST_MS));
            }
            let number = c.una.wrapping_add(c.tx.sent as u32);
            self.numbered(at, number, 0x11, &[]); // FIN, ack
        }
    }

    /// A segment at `number`; `seq` stays the number behind the last one ever sent.
    fn numbered(&mut self, at: usize, number: u32, flags: u8, data: &[u8]) {
        let top = self.conns[at].seq;
        let end = number.wrapping_add(data.len() as u32 + u32::from(flags & 1));
        self.conns[at].seq = number;
        self.tcp_segment(at, flags, data, &[]);
        let una = self.conns[at].una;
        self.conns[at].seq = if end.wrapping_sub(una) > top.wrapping_sub(una) { end } else { top };
    }

    /// Part of every look at the card: moves the buffers on and forgets the closed connections that are done.
    pub(super) fn drive_sends(&mut self) {
        let mut at = 0;
        while at < self.conns.len() {
            self.drive(at);
            let c = &self.conns[at];
            let late = c.tx.closing.as_ref().map(cpu::Deadline::expired);
            match late {
                Some(late) if late || c.state != 2 || !c.tx.busy() || c.tx.fin == Fin::Acked => {
                    if late && c.state == 2 {
                        self.tcp_segment(at, 0x04, &[], &[]);
                    }
                    self.conns.remove(at);
                }
                _ => at += 1,
            }
        }
    }

    fn unsent(&self) -> bool {
        self.conns.iter().any(|c| c.closing() || c.state == 2 && c.tx.busy())
    }

    /// Before a new connection: if there are `most` already, the oldest one that nobody has and that has delivered
    /// everything goes.
    pub(super) fn make_room(&mut self, most: usize) {
        if self.conns.len() >= most
            && let Some(at) = self.conns.iter().position(Conn::evictable)
        {
            self.tcp_segment(at, 0x04, &[], &[]);
            self.conns.remove(at);
        }
    }

    /// The socket of the connection at `at` is gone: what it holds is still sent, then the FIN.
    pub(super) fn close_conn(&mut self, at: usize) {
        let c = &mut self.conns[at];
        if c.state != 2 {
            self.conns.remove(at);
            return;
        }
        if c.tx.fin == Fin::Open {
            c.tx.fin = Fin::Asked;
        }
        c.tx.closing = Some(cpu::Deadline::after_ms(LINGER_MS));
        c.buffer = Vec::new();
        self.drive_sends();
    }
}

static PUMPING: AtomicBool = AtomicBool::new(false);

/// Starts the thread that moves the buffers, if there is none. Not with the network lock held.
pub(super) fn kick() {
    if !PUMPING.swap(true, Ordering::AcqRel) {
        task::spawn(pump);
    }
}

fn unsent() -> bool {
    let mut guard = NET.lock();
    let Some(net) = guard.as_mut() else { return false };
    net.poll();
    net.unsent()
}

fn pump() {
    loop {
        let seen = arrivals();
        if !unsent() {
            PUMPING.store(false, Ordering::Release);
            // something may have come while this one was leaving
            if !unsent() || PUMPING.swap(true, Ordering::AcqRel) {
                return;
            }
        }
        pause(seen);
    }
}

/// Copies as much of `data` into the connection's buffer as fits and says how much (0: it is full). Never waits for
/// the peer.
pub fn tcp_queue(socket: Socket, data: &[u8]) -> Result<usize, &'static str> {
    let queued = {
        let mut guard = NET.lock();
        let net = guard.as_mut().ok_or("no network card")?;
        net.poll();
        let at = net.conns.iter().position(|c| c.id == socket.0).ok_or("not connected")?;
        let c = &mut net.conns[at];
        if c.state != 2 || c.tx.fin != Fin::Open {
            return Err("connection lost");
        }
        let n = data.len().min(limit().saturating_sub(c.tx.buffer.len()));
        if c.tx.buffer.is_empty() {
            c.tx.tries = 0;
        }
        c.tx.buffer.extend(&data[..n]);
        net.drive(at);
        n
    };
    if queued > 0 {
        kick();
    }
    Ok(queued)
}

/// Whether `tcp_queue` would take something (also of a connection that is lost, which then says so).
pub fn tcp_room(socket: Socket) -> bool {
    let guard = NET.lock();
    let found = guard.as_ref().and_then(|net| net.conns.iter().find(|c| c.id == socket.0));
    found.is_none_or(|c| c.state != 2 || c.tx.buffer.len() < limit())
}

/// Sends `data` for the kernel's own connections: waits only while the buffer is full, and not for a peer that takes
/// nothing for 30 s.
pub fn tcp_send(socket: Socket, data: &[u8]) -> Result<(), &'static str> {
    let (mut done, mut end) = (0, cpu::Deadline::after_ms(30_000));
    loop {
        let seen = arrivals();
        let n = tcp_queue(socket, &data[done..])?;
        done += n;
        if done == data.len() {
            return Ok(());
        }
        if n > 0 {
            end = cpu::Deadline::after_ms(30_000);
        } else if end.expired() {
            return Err("the server takes the data too slowly");
        }
        pause(seen);
    }
}

/// The FIN follows what is in the buffer; the connection stays for what the peer still sends.
pub fn tcp_shutdown(socket: Socket) {
    {
        let mut guard = NET.lock();
        let Some(net) = guard.as_mut() else { return };
        let Some(at) = net.conns.iter().position(|c| c.id == socket.0 && c.state == 2) else { return };
        if net.conns[at].tx.fin == Fin::Open {
            net.conns[at].tx.fin = Fin::Asked;
        }
        net.drive(at);
    }
    kick();
}

/// Closes a connection of the kernel's own: waits a second for the peer to have everything, then goes on in the
/// background.
pub fn tcp_close(socket: Socket) {
    {
        let mut guard = NET.lock();
        let Some(net) = guard.as_mut() else { return };
        let Some(at) = net.conns.iter().position(|c| c.id == socket.0) else { return };
        net.close_conn(at);
    }
    kick();
    let end = cpu::Deadline::after_ms(1000);
    while !end.expired() {
        let seen = arrivals();
        let mut guard = NET.lock();
        let Some(net) = guard.as_mut() else { return };
        net.poll();
        if !net.conns.iter().any(|c| c.id == socket.0) {
            return;
        }
        drop(guard);
        pause(seen);
    }
}

/// For `selftest`: what a closed connection keeps and for how long, and the number of connections.
pub(super) fn selftest() -> bool {
    let mut c = Conn {
        id: 0,
        mac: [0; 6],
        remote: [0; 4],
        local_port: 0,
        remote_port: 0,
        state: 2,
        seq: 104,
        ack: 500,
        una: 100,
        window: 0,
        mss: 536,
        buffer: Vec::new(),
        reasm: Default::default(),
        fin: false,
        syn: (cpu::Deadline::after_ms(0), 0),
        tx: Default::default(),
    };
    c.tx.buffer.extend(b"data");
    c.tx.sent = 4;
    let open = !c.evictable();
    // closed, its time almost over, data not yet taken: it stays, and progress gives it its time again
    c.tx.closing = Some(cpu::Deadline::after_ms(0));
    let kept = !c.evictable();
    c.acknowledged(102, 1000);
    let renewed = !c.tx.closing.as_ref().is_some_and(cpu::Deadline::expired) && !c.evictable();
    c.take_in(500, b"late");
    let discarded = c.buffer.is_empty() && c.ack == 504;
    c.acknowledged(104, 1000);
    open && kept && renewed && discarded && c.evictable() && (8..=64).contains(&connections())
}
