//! The network of `dos -n`: the program's frames go through the translator of `guest -n` (`vm::guest::nat`). The
//! program sits alone on a made-up network with its own addresses; it sees only the answers to what it sent, and with
//! `--listen` the TCP connections other machines open to it.

use super::guest::Network;
use crate::vm::guest::{Link, Nat, Out};
use alloc::collections::VecDeque;
use alloc::vec::Vec;

/// Answers of the translator itself (ARP, DHCP, ping) that wait; more are dropped.
const REPLIES: usize = 16;

pub struct DosNet {
    nat: Nat,
    link: Network,
    replies: VecDeque<Vec<u8>>,
}

impl DosNet {
    /// Needs the Network right; one guest or DOS program at a time. `listen`: the program may be reached from other
    /// machines.
    pub fn open(listen: bool) -> Result<DosNet, &'static str> {
        let nat = if listen { Nat::listening() } else { Nat::default() };
        Ok(DosNet { nat, link: Network::open(true, listen)?, replies: VecDeque::new() })
    }

    pub fn send(&mut self, frame: &[u8]) {
        let Some((host, dns)) = self.link.host() else { return };
        match self.nat.outbound(frame, host, dns) {
            Out::Reply(reply) if self.replies.len() < REPLIES => self.replies.push_back(reply),
            Out::Send(packet) => self.link.send(&packet),
            Out::Reply(_) | Out::Nothing => {}
        }
    }

    pub fn receive(&mut self) -> Option<Vec<u8>> {
        if let Some(reply) = self.replies.pop_front() {
            return Some(reply);
        }
        let packet = self.link.receive()?;
        self.nat.inbound(&packet)
    }
}
