//! Networking: drivers for the Intel e1000 (the network card QEMU emulates by
//! default) and virtio-net, Ethernet, ARP, IPv4, ICMP echo, UDP, a DHCP client, a DNS resolver
//! and TCP with one connection at a time (stop and wait, no window scaling). If DHCP gets no answer the address of
//! QEMU's user network is used.
//!
//! A card with a receive interrupt (virtio-net through MSI-X) wakes the threads that wait for an answer; the others
//! (the e1000 has no message interrupt) are looked at every timer tick.

use crate::dma::Dma;
use crate::sync::Mutex;
use crate::{cpu, pci, println, task};
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// Receive interrupts so far, and whether the card has them.
static ARRIVALS: AtomicU64 = AtomicU64::new(0);
static INTERRUPT: AtomicBool = AtomicBool::new(false);
/// Bytes of the frames received and sent since boot, for the task manager. One relaxed add per frame.
static RECEIVED_BYTES: AtomicU64 = AtomicU64::new(0);
static SENT_BYTES: AtomicU64 = AtomicU64::new(0);

/// (bytes received, bytes sent) since boot.
pub fn traffic() -> (u64, u64) {
    (RECEIVED_BYTES.load(Ordering::Relaxed), SENT_BYTES.load(Ordering::Relaxed))
}

/// How long a waiter sleeps when the card has an interrupt: covers a lost one.
const FALLBACK_TICKS: u64 = 5;

fn wait_key() -> usize {
    &ARRIVALS as *const AtomicU64 as usize
}

/// Called by the card's interrupt handler: frames have arrived.
pub(crate) fn arrived() -> crate::irq::Claim {
    ARRIVALS.fetch_add(1, Ordering::Release);
    crate::task::wake(wait_key());
    crate::irq::Claim::Woke
}

/// The card raises an interrupt for received frames.
pub(crate) fn set_interrupt(on: bool) {
    INTERRUPT.store(on, Ordering::Relaxed);
}

/// Taken before looking at the card; `pause` then sleeps only if nothing has arrived since.
fn arrivals() -> u64 {
    ARRIVALS.load(Ordering::Acquire)
}

/// Waits for the next received frame after `seen`, or a tick on a card without interrupt.
fn pause(seen: u64) {
    if INTERRUPT.load(Ordering::Relaxed) {
        crate::irq::sleep_unless(wait_key(), FALLBACK_TICKS, || arrivals() != seen);
    } else {
        task::sleep(1);
    }
}

mod api;
mod choose;
mod dhcp;
mod e1000;
mod echo;
pub use echo::*;
mod guest;
mod listen;
pub use guest::{GuestLink, ephemeral_port, guest_port};
mod reasm;
pub(crate) use stack::selftest as tcp_selftest;
mod rtl8139;
mod send;
mod stack;
mod tcp;
mod udp;
mod userland;

pub use api::*;
#[cfg(feature = "linux-drivers")]
pub use choose::usb_changed;
pub use choose::{attach_usb, init, init_late};
use dhcp::*;
use e1000::*;
pub use listen::{tcp_accept, tcp_listen, tcp_unlisten, tcp_waiting};
pub use send::{tcp_close, tcp_queue, tcp_room, tcp_send, tcp_shutdown};
use stack::*;
pub use tcp::*;
pub use udp::udp_exchange;
pub use userland::*;

pub type Ip = [u8; 4];
type Mac = [u8; 6];
const BROADCAST: Mac = [0xFF; 6];

struct Net {
    nic: Nic,
    /// The place of `nic` in the order of the cards, and whether it has a receive interrupt (`choose`).
    rank: u8,
    interrupt: bool,
    /// The other cards of the PC.
    spares: Vec<choose::Card>,
    /// DHCP gave up while there was no link.
    retry: bool,
    ip: Ip,
    mask: Ip,
    gateway: Ip,
    arp: Vec<(Ip, Mac)>,
    replies: Vec<(u16, u16, Ip)>, // echo replies: identifier, sequence, sender
    next_id: u16,
    pings: Vec<Vec<u8>>, // replies for programs' ping sockets (echo.rs)
    dns: Ip,
    dhcp: bool,
    udp: Vec<(u16, Ip, u16, Vec<u8>)>, // received datagrams: local port, sender, its port, data
    conns: Vec<Conn>,
    /// Ports that programs listen on (`listen`).
    listeners: Vec<listen::Listener>,
    next_socket: u32,
}

/// A TCP connection.
struct Conn {
    id: u32,
    mac: Mac,
    remote: Ip,
    local_port: u16,
    remote_port: u16,
    state: u8, // 0 closed, 1 SYN sent, 2 established
    seq: u32,  // next sequence number to send
    ack: u32,  // next sequence number expected
    una: u32,  // oldest unacknowledged by the peer
    /// The peer's receive window (latest segment) and maximum segment size (SYN-ACK option, else 536).
    window: u32,
    mss: usize,
    buffer: Vec<u8>,
    /// Segments that arrived ahead of `ack`.
    reasm: reasm::Reassembly,
    fin: bool,
    /// While state 1: when the SYN is sent again, and how many were sent.
    syn: (cpu::Deadline, u8),
    /// What it sends (send.rs).
    tx: send::Sending,
}

static NET: Mutex<Option<Net>> = Mutex::new(None);
