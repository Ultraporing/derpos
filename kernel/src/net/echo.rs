//! ICMP echo for the ping sockets of programs (process/sock/ping.rs). A socket claims an identifier; the stack keeps
//! the replies that carry one, and only those. A program never chooses what goes on the wire: the identifier is the
//! claimed one and the message is an echo request.

use super::*;
use crate::sync::Lock;

/// The identifiers of programs' ping sockets, with how many replies have arrived for each.
static IDS: Lock<Vec<(u16, u64)>> = Lock::new(Vec::new());
/// Replies waiting to be read, in all; the oldest goes when a flood arrives.
const WAITING: usize = 32;
/// Of those, for one socket: a flood for one does not push out the others' replies.
const WAITING_EACH: usize = 8;
/// Hosts that did not answer the address request, with the tick until which they are not waited for again.
static SILENT: Lock<Vec<(Ip, u64)>> = Lock::new(Vec::new());
const SILENT_SECONDS: u64 = 10;
/// The most bytes of an ICMP message: one Ethernet frame.
pub const ECHO_MAX: usize = 1480;

/// An identifier no other socket has, from the upper half (the shell's `ping` counts from the bottom).
pub fn echo_claim() -> u16 {
    loop {
        let id = u16::from_le_bytes(crate::rng::bytes::<2>()) | 0x8000;
        let mut ids = IDS.lock();
        if !super::guest_port(id) && !ids.iter().any(|i| i.0 == id) {
            ids.push((id, 0));
            return id;
        }
    }
}

/// The socket of `id` is gone (may be called with interrupts off). What is still queued for it is dropped with the
/// next flood or claim.
pub fn echo_release(id: u16) {
    IDS.lock().retain(|i| i.0 != id);
}

/// How many replies have arrived for `id`, for edge triggered epolls.
pub fn echo_arrivals(id: u16) -> u64 {
    IDS.lock().iter().find(|i| i.0 == id).map_or(0, |i| i.1)
}

/// An echo reply has arrived, as the whole IPv4 packet `packet` with its ICMP message at `header`: true if it is for
/// a program's socket.
pub(super) fn echo_arrived(queue: &mut Vec<Vec<u8>>, packet: &[u8], header: usize) -> bool {
    let id = u16::from_be_bytes([packet[header + 4], packet[header + 5]]);
    let mut ids = IDS.lock();
    let Some(entry) = ids.iter_mut().find(|i| i.0 == id) else { return false };
    entry.1 += 1;
    // what belongs to closed sockets goes first
    queue.retain(|p| ids.iter().any(|i| i.0 == echo_id(p)));
    if queue.iter().filter(|p| echo_id(p) == id).count() >= WAITING_EACH {
        if let Some(oldest) = queue.iter().position(|p| echo_id(p) == id) {
            queue.remove(oldest);
        }
    }
    if queue.len() >= WAITING {
        queue.remove(0);
    }
    queue.push(packet.to_vec());
    true
}

fn echo_id(packet: &[u8]) -> u16 {
    let header = usize::from(packet[0] & 15) * 4;
    u16::from_be_bytes([packet[header + 4], packet[header + 5]])
}

/// Sends the echo request `message` (at least 8 bytes, at most `ECHO_MAX`) with `id` to `destination`. A host that
/// does not answer the address request is a lost request, not an error: a ping program goes on and counts it.
pub fn echo_send(destination: Ip, id: u16, message: &[u8]) -> Result<(), &'static str> {
    if !(8..=ECHO_MAX).contains(&message.len()) {
        return Err("bad length");
    }
    let mut echo = message.to_vec();
    (echo[0], echo[1]) = (8, 0);
    echo[2..4].fill(0);
    echo[4..6].copy_from_slice(&id.to_be_bytes());
    let sum = checksum(&echo);
    echo[2..4].copy_from_slice(&sum.to_be_bytes());
    let Some(mac) = address_of(destination)? else { return Ok(()) };
    let mut guard = NET.lock();
    let net = guard.as_mut().ok_or("no network card")?;
    if net.ipv4(mac, destination, 1, &echo) { Ok(()) } else { Err("could not send") }
}

/// The MAC address a packet for `destination` goes to, or None if nobody answers for it. Unlike `Net::resolve` the
/// network lock is not held while waiting, and a host that stayed silent is only asked, not waited for, for a while.
fn address_of(destination: Ip) -> Result<Option<Mac>, &'static str> {
    let (hop, silent) = {
        let mut guard = NET.lock();
        let net = guard.as_mut().ok_or("no network card")?;
        net.reselect();
        let hop = net.next_hop(destination);
        net.poll();
        if let Some(entry) = net.arp.iter().find(|e| e.0 == hop) {
            return Ok(Some(entry.1));
        }
        let now = cpu::ticks();
        let mut silent = SILENT.lock();
        silent.retain(|s| s.1 > now);
        (hop, silent.iter().any(|s| s.0 == hop))
    };
    for _ in 0..3 {
        let mut seen = arrivals();
        NET.lock().as_mut().ok_or("no network card")?.arp_packet(1, [0; 6], hop, BROADCAST);
        if silent {
            return Ok(None);
        }
        let end = cpu::Deadline::after_ms(400);
        while !end.expired() {
            pause(seen);
            seen = arrivals();
            let mut guard = NET.lock();
            let net = guard.as_mut().ok_or("no network card")?;
            net.poll();
            if let Some(entry) = net.arp.iter().find(|e| e.0 == hop) {
                return Ok(Some(entry.1));
            }
        }
    }
    let mut silent = SILENT.lock();
    if silent.len() >= 32 {
        silent.remove(0);
    }
    silent.push((hop, cpu::ticks() + SILENT_SECONDS * cpu::TIMER_HZ));
    Ok(None)
}

/// The oldest reply for `id`, only from `from` if given: the whole IPv4 packet. `keep` leaves it there.
pub fn echo_take(id: u16, from: Option<Ip>, keep: bool) -> Option<Vec<u8>> {
    let mut guard = NET.lock();
    let net = guard.as_mut()?;
    net.poll();
    let at = net.pings.iter().position(|p| echo_id(p) == id && from.is_none_or(|f| p[12..16] == f))?;
    Some(if keep { net.pings[at].clone() } else { net.pings.remove(at) })
}
