//! Networking: drivers for the Intel e1000 (the network card QEMU emulates by
//! default) and virtio-net, Ethernet, ARP, IPv4, ICMP echo, UDP, a DHCP client, a DNS resolver
//! and TCP with one connection at a time (stop and wait, no window scaling). Polled, no interrupts. If DHCP gets no answer the address of QEMU's
//! user network is used.

use crate::dma::Dma;
use crate::sync::Mutex;
use crate::{cpu, pci, println, task};
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;

mod api;
mod dhcp;
mod e1000;
mod stack;
mod tcp;
mod udp;

pub use api::*;
use dhcp::*;
use e1000::*;
use stack::*;
pub use tcp::*;
pub use udp::udp_exchange;

pub type Ip = [u8; 4];
type Mac = [u8; 6];
const BROADCAST: Mac = [0xFF; 6];

struct Net {
    nic: Nic,
    ip: Ip,
    mask: Ip,
    gateway: Ip,
    arp: Vec<(Ip, Mac)>,
    replies: Vec<(u16, u16, Ip)>, // echo replies: identifier, sequence, sender
    next_id: u16,
    dns: Ip,
    dhcp: bool,
    udp: Vec<(u16, Ip, u16, Vec<u8>)>, // received datagrams: local port, sender, its port, data
    conns: Vec<Conn>,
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
    buffer: Vec<u8>,
    fin: bool,
}

static NET: Mutex<Option<Net>> = Mutex::new(None);
