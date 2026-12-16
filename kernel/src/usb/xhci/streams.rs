//! What a driver with several transfers in flight needs (UAS): bulk streams (xHCI 4.12, one ring per stream behind a
//! linear stream context array), lists of TRBs on one ring, waiting for several pipes and taking them back.
//! A "pipe" is an endpoint and a stream; stream 0 is the endpoint's own ring.

use super::*;

/// A stream endpoint's memory: the context array the controller reads and the rings it points to.
pub(super) struct Streams {
    pub(super) array: Dma,
    pub(super) pipes: Vec<Endpoint>, // stream n is entry n - 1; stream 0 is reserved
}

impl Streams {
    /// `2^log` stream contexts, each but the first with a ring of its own.
    pub(super) fn new(log: u8) -> Option<Streams> {
        let count = 1usize << log.clamp(2, 8);
        let mut array = Dma::new((count * 16).next_multiple_of(4096))?;
        let mut pipes = Vec::with_capacity(count - 1);
        for stream in 1..count {
            let ring = Ring::new()?;
            let head = ring.head() | 1 << 1; // stream context type 1: a transfer ring
            array.write32(stream * 16, head as u32);
            array.write32(stream * 16 + 4, (head >> 32) as u32);
            pipes.push(Endpoint { ring: Some(ring), ..Default::default() });
        }
        Some(Streams { array, pipes })
    }
}

impl Endpoint {
    fn pipe_mut(&mut self, stream: u16) -> Option<&mut Endpoint> {
        if stream == 0 {
            return if self.streams.is_none() { Some(self) } else { None };
        }
        self.streams.as_mut()?.pipes.get_mut(stream as usize - 1)
    }

    fn pipe(&self, stream: u16) -> Option<&Endpoint> {
        match (stream, &self.streams) {
            (0, None) => Some(self),
            (0, Some(_)) | (_, None) => None,
            (n, Some(s)) => s.pipes.get(n as usize - 1),
        }
    }
}

impl Controller {
    /// xHCI speed id of the device: 1 full, 2 low, 3 high, 4 and up SuperSpeed.
    pub fn speed(&self, device: usize) -> u32 {
        self.devices[device].speed
    }

    /// log2 of the largest stream context array the controller takes; 0 without streams.
    pub fn stream_limit(&self) -> u8 {
        self.max_psa
    }

    /// Queues the buffers one after the other on a pipe, one interrupt at the end. Nothing may be pending on it.
    /// A buffer must not cross 64 KiB.
    pub fn queue_list(&mut self, device: usize, address: u8, stream: u16, buffers: &[(u64, u32)]) -> Result<()> {
        if address & 15 == 0 || buffers.is_empty() || buffers.len() > 64 {
            return Err(Error::Failed);
        }
        let index = dci(address);
        let d = &mut self.devices[device];
        let (slot, dead) = (d.slot, d.dead);
        let e = d.endpoints[index].pipe_mut(stream).ok_or(Error::Failed)?;
        if dead || e.submitted || buffers.iter().any(|&(_, length)| length > 65536) {
            return Err(Error::Failed);
        }
        let ring = e.ring.as_mut().ok_or(Error::Failed)?;
        for (n, &(buffer, length)) in buffers.iter().enumerate() {
            let flags = if n + 1 == buffers.len() { ISP | IOC } else { 0 };
            let trb = ring.push(buffer, length, NORMAL << 10 | flags);
            (e.data_trb, e.last_trb, e.length, e.residual) = (trb, trb, length, 0);
        }
        (e.busy, e.submitted) = (true, true);
        write32(self.doorbells + 4 * slot as usize, index as u32 | (stream as u32) << 16);
        Ok(())
    }

    /// Is a transfer on this pipe still going?
    pub fn pipe_busy(&self, device: usize, address: u8, stream: u16) -> bool {
        self.devices[device].endpoints[dci(address)].pipe(stream).is_some_and(|e| e.busy)
    }

    /// Did a transfer on this endpoint (any stream) end with an error? The endpoint is halted then.
    pub fn pipe_failed(&self, device: usize, address: u8) -> bool {
        let e = &self.devices[device].endpoints[dci(address)];
        let failed = |e: &Endpoint| e.submitted && !e.busy && e.code != CC_SUCCESS && e.code != CC_SHORT;
        failed(e) || e.streams.as_ref().is_some_and(|s| s.pipes.iter().any(failed))
    }

    /// The end of a transfer: the bytes it moved, an error, or `Ok(None)` while it goes on.
    pub fn pipe_take(&mut self, device: usize, address: u8, stream: u16) -> Result<Option<usize>> {
        let d = &mut self.devices[device];
        let e = d.endpoints[dci(address)].pipe_mut(stream).ok_or(Error::Failed)?;
        if !e.submitted {
            return Err(Error::Failed);
        }
        if e.busy {
            return Ok(None);
        }
        e.submitted = false;
        if e.code != CC_SUCCESS && e.code != CC_SHORT {
            return Err(if e.code == CC_STALL { Error::Stalled } else { Error::Failed });
        }
        Ok(Some((e.length - e.residual.min(e.length)) as usize))
    }

    /// Handles events until `done` or for `ms`; false on time-out. Unlike `transfer` the device is kept: the caller
    /// must `halt` what is still pending before it gives the buffers away.
    pub fn wait_pipes(&mut self, device: usize, ms: u64, mut done: impl FnMut(&Controller) -> bool) -> bool {
        self.wait_events(ms, |c| c.dead || c.devices[device].dead || done(c))
            && !self.dead
            && !self.devices[device].dead
    }

    /// The state in the device context: 1 running, 2 halted, 3 stopped, 4 error.
    fn endpoint_state(&self, device: usize, index: usize) -> u32 {
        self.devices[device].output.read32(index * self.context_size) & 7
    }

    /// Stops the endpoint, so that the controller does no more DMA for anything queued on it; what was pending is
    /// forgotten. False if it could not be stopped (then only `disable` is left).
    pub fn halt(&mut self, device: usize, address: u8) -> bool {
        let index = dci(address);
        if self.devices[device].dead {
            return false;
        }
        let ids = (index as u32) << 16 | (self.devices[device].slot as u32) << 24;
        // never added (a configuration that the controller refused): nothing can be queued there
        if self.endpoint_state(device, index) == 0 {
            return true;
        }
        // the state can turn from running into halted while the command is on its way: look twice
        for _ in 0..2 {
            let ok = match self.endpoint_state(device, index) {
                1 => self.command(0, STOP_ENDPOINT << 10 | ids).is_ok(),
                2 => self.command(0, RESET_ENDPOINT << 10 | ids).is_ok(),
                3 | 4 => true,
                _ => return false,
            };
            if ok {
                let e = &mut self.devices[device].endpoints[index];
                (e.busy, e.submitted) = (false, false);
                for s in e.streams.iter_mut().flat_map(|s| s.pipes.iter_mut()) {
                    (s.busy, s.submitted) = (false, false);
                }
                return true;
            }
        }
        false
    }

    /// Takes back one pending transfer: the endpoint is stopped and the pipe's ring is moved past what was queued.
    /// Other streams of the endpoint must be idle.
    pub fn cancel(&mut self, device: usize, address: u8, stream: u16) -> bool {
        if !self.halt(device, address) {
            return false;
        }
        let index = dci(address);
        let ids = (index as u32) << 16 | (self.devices[device].slot as u32) << 24;
        let Some(ring) = self.devices[device].endpoints[index].pipe(stream).and_then(|e| e.ring.as_ref()) else {
            return false;
        };
        let head = ring.head() | if stream == 0 { 0 } else { 1 << 1 };
        self.command_with(head, (stream as u32) << 16, SET_DEQUEUE << 10 | ids).is_ok()
    }

    /// Gives the device up: its slot is disabled, so nothing of it is read or written any more.
    pub fn disable(&mut self, device: usize) {
        self.devices[device].dead = true;
        self.remove_device(device);
    }
}
