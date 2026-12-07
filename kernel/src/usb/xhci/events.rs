//! Event ring handling and commands.

use super::*;

impl Controller {
    pub(super) fn handle_events(&mut self) {
        let mut any = false;
        loop {
            let at = self.event_index * 16;
            let control = self.events.read32(at + 12);
            if control & 1 != self.event_cycle {
                break;
            }
            fence(Ordering::SeqCst);
            let trb = self.events.read32(at) as u64 | (self.events.read32(at + 4) as u64) << 32;
            let status = self.events.read32(at + 8);
            let (kind, slot, code) = (control >> 10 & 63, (control >> 24) as u8, (status >> 24) as u8);
            if kind == COMMAND_EVENT && trb == self.command_trb {
                self.command_result = Some((code, slot));
            } else if kind == TRANSFER_EVENT {
                if let Some(d) = self.devices.iter_mut().find(|d| d.slot == slot) {
                    let e = &mut d.endpoints[(control >> 16 & 31) as usize];
                    let ok = code == CC_SUCCESS || code == CC_SHORT;
                    if e.busy {
                        if ok && trb == e.data_trb {
                            e.residual = status & 0xFF_FFFF;
                        }
                        // a short data stage of a control transfer: status follows
                        if !ok || trb == e.last_trb {
                            e.code = code;
                            e.busy = false;
                        }
                    }
                }
            }
            any = true;
            self.event_index += 1;
            if self.event_index == RING_TRBS {
                self.event_index = 0;
                self.event_cycle ^= 1;
            }
        }
        if any {
            // bit 3 clears Event Handler Busy
            write64(self.runtime + 0x38, (self.events.addr() + self.event_index as u64 * 16) | 8);
        }
    }

    /// Waits until the events say `done`, sleeping on the interrupt where there is one. False after `ms`.
    fn wait_events(&mut self, ms: u64, mut done: impl FnMut(&Controller) -> bool) -> bool {
        crate::irq::wait_for(self.runtime, ms, self.interrupt, || {
            self.handle_events();
            let finished = done(self);
            if !finished && self.interrupt {
                // an interrupt for events that were read before it arrived leaves the ring marked busy
                write64(self.runtime + 0x38, (self.events.addr() + self.event_index as u64 * 16) | 8);
            }
            finished
        })
    }

    /// Runs one command; returns the slot of the completion event.
    pub(super) fn command(&mut self, parameter: u64, control: u32) -> Result<u8> {
        if self.dead {
            return Err(Error::Failed);
        }
        self.command_result = None;
        self.command_trb = self.command_ring.push(parameter, 0, control);
        write32(self.doorbells, 0);
        if !self.wait_events(2000, |c| c.command_result.is_some()) {
            println!("xhci: command {} timed out, controller disabled", control >> 10 & 63);
            self.dead = true;
            return Err(Error::Failed);
        }
        match self.command_result {
            Some((CC_SUCCESS, slot)) => Ok(slot),
            other => {
                println!("xhci: command {} failed, code {}", control >> 10 & 63, other.map_or(0, |r| r.0));
                Err(Error::Failed)
            }
        }
    }

    /// After a stall or error the endpoint is halted: reset it and skip the TRB.
    pub(super) fn reset_endpoint(&mut self, device: usize, index: usize) -> Result<()> {
        let d = &mut self.devices[device];
        let ids = (index as u32) << 16 | (d.slot as u32) << 24;
        d.endpoints[index].busy = false;
        let head = d.endpoints[index].ring.as_ref().ok_or(Error::Failed)?.head();
        self.command(0, RESET_ENDPOINT << 10 | ids)?;
        self.command(head, SET_DEQUEUE << 10 | ids)?;
        Ok(())
    }

    pub(super) fn wait_endpoint(&mut self, device: usize, index: usize, ms: u64) -> Result<()> {
        let finished = self.wait_events(ms, |c| c.dead || !c.devices[device].endpoints[index].busy);
        if !finished || self.devices[device].endpoints[index].busy {
            println!("usb: transfer timed out, device on port {} disabled", self.devices[device].port);
            self.devices[device].dead = true;
            return Err(Error::Failed);
        }
        Ok(())
    }
}
