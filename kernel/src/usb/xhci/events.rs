//! Event ring handling and commands.

use super::*;

impl Controller {
    /// Reads all event rings. True if there was anything.
    pub(super) fn handle_events(&mut self) -> bool {
        (0..self.rings.len()).fold(false, |any, ring| self.drain(ring) | any)
    }

    /// After the input look: reads what is left on the event rings and clears Event Handler Busy on every one. An
    /// interrupt for events that were read before it arrived leaves it set, and while it is set the interrupter sends no
    /// further message. The other way round, a ring that is not empty when the flag is cleared raises the next interrupt
    /// at once: events for a driver that does not look now (a network adapter) must be read here, else the input thread
    /// wakes without end and holds the USB lock most of the time (#209). True if there were such events: one may be a key or a port change that came
    /// after the look at them and has no interrupt of its own any more, so the caller looks again soon.
    pub fn rearm(&mut self) -> bool {
        if !self.interrupt || self.dead {
            return false;
        }
        let any = self.handle_events();
        (0..self.rings.len()).for_each(|ring| self.acknowledge(ring));
        any
    }

    /// Tells the controller how far a ring has been read; bit 3 clears Event Handler Busy.
    fn acknowledge(&self, ring: usize) {
        let r = &self.rings[ring];
        write64(r.registers + 0x18, (r.page.phys() + r.index as u64 * 16) | 8);
    }

    fn drain(&mut self, ring: usize) -> bool {
        let mut any = false;
        loop {
            let r = &self.rings[ring];
            let at = r.index * 16;
            let control = r.page.read32(at + 12);
            if control & 1 != r.cycle {
                break;
            }
            fence(Ordering::SeqCst);
            let trb = r.page.read32(at) as u64 | (r.page.read32(at + 4) as u64) << 32;
            let status = r.page.read32(at + 8);
            let (kind, slot, code) = (control >> 10 & 63, (control >> 24) as u8, (status >> 24) as u8);
            if kind == COMMAND_EVENT && trb == self.command_trb {
                self.command_result = Some((code, slot));
            } else if kind == TRANSFER_EVENT {
                if let Some(d) = self.devices.iter_mut().find(|d| d.slot == slot) {
                    let e = &mut d.endpoints[(control >> 16 & 31) as usize];
                    let ok = code == CC_SUCCESS || code == CC_SHORT;
                    let complete = |e: &mut Endpoint| {
                        if !e.busy {
                            return;
                        }
                        if ok && trb == e.data_trb {
                            e.residual = status & 0xFF_FFFF;
                        }
                        // a short data stage of a control transfer: status follows
                        if !ok || trb == e.last_trb {
                            e.code = code;
                            e.busy = false;
                        }
                    };
                    match &mut e.streams {
                        None => complete(e),
                        // the event names the TRB, not the stream; an error that names none ends them all
                        Some(s) => match s.pipes.iter_mut().position(|p| p.busy && p.data_trb == trb) {
                            Some(n) => complete(&mut s.pipes[n]),
                            None if !ok => s.pipes.iter_mut().for_each(complete),
                            None => {}
                        },
                    }
                }
            }
            any = true;
            let r = &mut self.rings[ring];
            r.index += 1;
            if r.index == RING_TRBS {
                r.index = 0;
                r.cycle ^= 1;
            }
        }
        if any {
            self.acknowledge(ring);
        }
        any
    }

    /// Waits until the events say `done`, sleeping on the interrupt where there is one. False after `ms`.
    pub(super) fn wait_events(&mut self, ms: u64, mut done: impl FnMut(&Controller) -> bool) -> bool {
        crate::irq::wait_for(self.runtime, ms, self.interrupt, || {
            self.handle_events();
            let finished = done(self);
            if !finished && self.interrupt {
                // an interrupt for events that were read before it arrived leaves the ring marked busy
                self.acknowledge(0);
            }
            finished
        })
    }

    /// Runs one command; returns the slot of the completion event.
    pub(super) fn command(&mut self, parameter: u64, control: u32) -> Result<u8> {
        self.command_with(parameter, 0, control)
    }

    pub(super) fn command_with(&mut self, parameter: u64, status: u32, control: u32) -> Result<u8> {
        if self.dead {
            return Err(Error::Failed);
        }
        self.command_result = None;
        self.command_trb = self.command_ring.push(parameter, status, control);
        write32(self.doorbells, 0);
        if !self.wait_events(2000, |c| c.command_result.is_some()) {
            println!("xhci: command {} timed out, controller disabled", control >> 10 & 63);
            write32(self.op + USBCMD, 0); // stopped: it must not write into buffers that are freed from now on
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
            // the transfer is still queued and its buffer will be freed: take the slot away from the controller
            self.remove_device(device);
            return Err(Error::Failed);
        }
        Ok(())
    }
}
