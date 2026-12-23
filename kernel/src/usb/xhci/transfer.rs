//! Control, bulk and interrupt transfers.

use super::*;

impl Controller {
    /// Control transfer on EP0, at most one page. Returns bytes transferred.
    pub fn control(
        &mut self,
        device: usize,
        kind: u8,
        request: u8,
        value: u16,
        index: u16,
        data: &mut [u8],
    ) -> Result<usize> {
        let d = &mut self.devices[device];
        let length = data.len();
        let input = kind & 0x80 != 0;
        if d.dead || length > 4096 {
            return Err(Error::Failed);
        }
        if !input {
            d.buffer.bytes()[..length].copy_from_slice(data);
        }
        let setup =
            kind as u64 | (request as u64) << 8 | (value as u64) << 16 | (index as u64) << 32 | (length as u64) << 48;
        let (buffer, slot) = (d.buffer.phys(), d.slot);
        let e = &mut d.endpoints[1];
        let ring = e.ring.as_mut().ok_or(Error::Failed)?;
        let transfer_type = if length == 0 {
            0
        } else if input {
            3
        } else {
            2
        };
        ring.push(setup, 8, SETUP << 10 | IDT | transfer_type << 16);
        e.data_trb = 0;
        if length > 0 {
            e.data_trb = ring.push(buffer, length as u32, DATA << 10 | ISP | (input as u32) << 16);
        }
        e.last_trb = ring.push(0, 0, STATUS << 10 | IOC | ((length == 0 || !input) as u32) << 16);
        e.residual = 0;
        e.busy = true;
        write32(self.doorbells + 4 * slot as usize, 1);
        self.wait_endpoint(device, 1, 3000)?;
        let e = &self.devices[device].endpoints[1];
        let (code, residual) = (e.code, e.residual as usize);
        if code != CC_SUCCESS && code != CC_SHORT {
            let _ = self.reset_endpoint(device, 1);
            return Err(if code == CC_STALL { Error::Stalled } else { Error::Failed });
        }
        let got = length - residual.min(length);
        if input {
            data[..got].copy_from_slice(&self.devices[device].buffer.bytes()[..got]);
        }
        Ok(got)
    }

    /// Queues a bulk or interrupt transfer. The buffer must not cross 64 KiB.
    /// The completion is reported on the ring for what devices send by themselves (a key, a movement, a packet),
    /// whose interrupt wakes the input thread. `transfer` is for what the caller waits for.
    pub fn submit(&mut self, device: usize, address: u8, buffer: u64, length: u32) -> Result<()> {
        let ring = self.rings.len() as u32 - 1;
        self.queue(ring, device, address, buffer, length)
    }

    fn queue(&mut self, target: u32, device: usize, address: u8, buffer: u64, length: u32) -> Result<()> {
        // endpoint 0 is the control pipe (its own ring, `control`): a bulk transfer must not be queued on it
        if address & 15 == 0 {
            return Err(Error::Failed);
        }
        let index = dci(address);
        let d = &mut self.devices[device];
        let slot = d.slot;
        let dead = d.dead;
        let e = d.endpoints.get_mut(index).ok_or(Error::Failed)?;
        if dead || e.submitted || length > 65536 {
            return Err(Error::Failed);
        }
        let ring = e.ring.as_mut().ok_or(Error::Failed)?;
        let trb = ring.push(buffer, length | target << 22, NORMAL << 10 | ISP | IOC);
        (e.data_trb, e.last_trb, e.length, e.residual) = (trb, trb, length, 0);
        (e.busy, e.submitted) = (true, true);
        (e.since, e.rung_again) = (cpu::ticks(), false);
        // the clock runs from the first frame without an answer: a host that keeps asking does not put it off.
        // After a restart the watch begins again some time later (a quiet network answers nothing for long).
        let now = cpu::ticks().max(1);
        let again = d.out_step >= 2 && now.saturating_sub(d.last_out) > stuck::AGAIN;
        if address & 0x80 == 0 && (d.last_out == 0 || again) {
            (d.last_out, d.out_step) = (now, 0);
        }
        write32(self.doorbells + 4 * slot as usize, index as u32);
        Ok(())
    }

    /// Ok(None) while pending, Ok(Some(bytes)) when done.
    pub fn result(&mut self, device: usize, address: u8) -> Result<Option<usize>> {
        self.handle_events();
        let index = dci(address);
        let d = &mut self.devices[device];
        let dead = d.dead;
        let e = &mut d.endpoints[index];
        if !e.submitted {
            return Err(Error::Failed);
        }
        if e.busy {
            return if dead { Err(Error::Failed) } else { Ok(None) };
        }
        e.submitted = false;
        let (code, got) = (e.code, e.length - e.residual.min(e.length));
        if code != CC_SUCCESS && code != CC_SHORT {
            stuck::say_failed(self.devices[device].port, address, code);
            self.reset_endpoint(device, index)?;
            // CLEAR_FEATURE(ENDPOINT_HALT)
            self.control(device, 0x02, 1, 0, address as u16, &mut [])?;
            return Err(if code == CC_STALL { Error::Stalled } else { Error::Failed });
        }
        let context_size = self.context_size;
        let d = &mut self.devices[device];
        if stuck::is_bulk_in(d, context_size, index) {
            // anything that came in (even nothing: a zero-length packet) shows that the device answers
            (d.last_out, d.out_step) = (0, 0);
        }
        Ok(Some(got as usize))
    }

    pub fn transfer(&mut self, device: usize, address: u8, buffer: u64, length: u32, ms: u64) -> Result<usize> {
        self.queue(0, device, address, buffer, length)?;
        self.wait_endpoint(device, dci(address), ms)?;
        self.result(device, address)?.ok_or(Error::Failed)
    }
}
