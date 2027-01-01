//! The network of `guest -n`: the guest's translator (`vm::guest::nat`) on the host's card.

use crate::cpu;
use crate::net::GuestLink;
use crate::session::{Right, policy};
use crate::vm::guest::{Ip, Link, NAT_PORTS};
use alloc::vec::Vec;

pub struct Network {
    link: Option<GuestLink>,
    /// When the card was looked at last (TSC).
    looked: u64,
}

impl Network {
    /// `listen`: TCP connections from other machines reach it too.
    pub fn open(wanted: bool, listen: bool) -> Result<Network, &'static str> {
        if !wanted {
            return Ok(Network { link: None, looked: 0 });
        }
        if !policy::refuse_unless(Right::Network) {
            return Err("the network is not allowed");
        }
        GuestLink::open(NAT_PORTS, listen).map(|link| Network { link: Some(link), looked: 0 })
    }
}

impl Link for Network {
    fn host(&mut self) -> Option<(Ip, Ip)> {
        self.link.as_ref()?.host()
    }

    fn send(&mut self, packet: &[u8]) {
        if let Some(link) = &mut self.link {
            link.send(packet);
        }
    }

    fn receive(&mut self) -> Option<Vec<u8>> {
        let link = self.link.as_mut()?;
        // the guest asks before every entry: the card is looked at once a millisecond
        let now = cpu::rdtsc();
        if now.wrapping_sub(self.looked) > cpu::tsc_per_second() / 1000 {
            self.looked = now;
            link.poll();
        }
        link.receive()
    }
}
