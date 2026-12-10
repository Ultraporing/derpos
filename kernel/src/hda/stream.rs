//! The continuous output: a ring buffer that the caller keeps filling while the stream plays it.

use super::*;

/// Sixteen entries of 4 KiB (21 ms each): a completion interrupt every 21 ms paces the writer, well inside `AHEAD`.
const RING_ENTRIES: usize = 16;
const RING_CHUNK: usize = 4 << 10;
/// How far ahead of the playing position the writer may fill the ring: about 80 ms at 48 kHz stereo 16 bit.
const AHEAD: u64 = 48 * 4 * 80;

impl Hda {
    fn stream_start(&mut self) -> Result<(), &'static str> {
        if self.ring.is_some() {
            return Ok(());
        }
        let bytes = RING_ENTRIES * RING_CHUNK;
        let mut data = Dma::new(bytes).ok_or("out of memory")?;
        data.bytes().fill(0);
        let mut list = Dma::aligned(RING_ENTRIES * 16, 128).ok_or("out of memory")?;
        for i in 0..RING_ENTRIES {
            let address = data.addr() + (i * RING_CHUNK) as u64;
            list.write32(i * 16, address as u32);
            list.write32(i * 16 + 4, (address >> 32) as u32);
            list.write32(i * 16 + 8, RING_CHUNK as u32);
            list.write32(i * 16 + 12, 1); // interrupt on completion
        }
        let sd = self.output_stream;
        self.w8(sd + SD_CTL, 0);
        let end = cpu::Deadline::after_ms(50);
        while self.r8(sd + SD_CTL) & 1 != 0 && !end.expired() {}
        self.w8(sd + SD_CTL, 1);
        let end = cpu::Deadline::after_ms(50);
        while self.r8(sd + SD_CTL) & 1 == 0 && !end.expired() {}
        self.w8(sd + SD_CTL, 0);
        let end = cpu::Deadline::after_ms(50);
        while self.r8(sd + SD_CTL) & 1 != 0 && !end.expired() {}
        self.w8(sd + SD_STS, 0x1C);
        self.w8(sd + SD_CTL + 2, 1 << 4);
        self.w32(sd + SD_CBL, bytes as u32);
        self.w16(sd + SD_LVI, (RING_ENTRIES - 1) as u16);
        self.w16(sd + SD_FMT, 0x0011);
        self.w32(sd + SD_BDLPL, list.addr() as u32);
        self.w32(sd + SD_BDLPU, (list.addr() >> 32) as u32);
        self.verb16(self.dac, 0x2, 0x0011);
        self.w8(sd + SD_CTL, 2 | (interrupt::on() as u8) << 2); // run, interrupt on completion
        self.ring = Some(Ring { data, bytes, played: 0, last: 0, written: 0, cleared: 0, _list: list });
        Ok(())
    }

    /// Brings the position up to date, silences what has been played and returns how many frames fit now.
    fn stream_sync(&mut self) -> usize {
        let position = self.r32(self.output_stream + SD_LPIB) as usize;
        let Some(ring) = self.ring.as_mut() else { return 0 };
        let position = position % ring.bytes;
        ring.played += ((position + ring.bytes - ring.last) % ring.bytes) as u64;
        ring.last = position;
        // behind the stream (an underrun): continue a little ahead of it
        if ring.written < ring.played {
            ring.written = ring.played + 48 * 4 * 5;
        }
        // what has been played is silence from now on, unless it is written again
        while ring.cleared < ring.played {
            let n =
                ((ring.played - ring.cleared) as usize).min(ring.bytes - (ring.cleared % ring.bytes as u64) as usize);
            let at = (ring.cleared % ring.bytes as u64) as usize;
            ring.data.bytes()[at..at + n].fill(0);
            ring.cleared += n as u64;
        }
        (ring.played + AHEAD).saturating_sub(ring.written) as usize / 4
    }

    /// Writes as many frames as fit without running into the played part; returns how many were taken.
    fn stream_push(&mut self, samples: &[i16]) -> usize {
        let frames = (samples.len() / 2).min(self.stream_sync());
        let Some(ring) = self.ring.as_mut() else { return 0 };
        for (i, pair) in samples[..frames * 2].chunks_exact(2).enumerate() {
            let at = ((ring.written + i as u64 * 4) % ring.bytes as u64) as usize;
            let bytes = ring.data.bytes();
            bytes[at..at + 2].copy_from_slice(&pair[0].to_le_bytes());
            bytes[at + 2..at + 4].copy_from_slice(&pair[1].to_le_bytes());
        }
        ring.written += frames as u64 * 4;
        frames
    }

    fn stream_stop(&mut self) {
        if let Some(mut ring) = self.ring.take() {
            ring.data.bytes().fill(0); // whatever the controller still fetches is silence
            self.w8(self.output_stream + SD_CTL, 0);
            self.w8(self.output_stream + SD_STS, 0x1C);
            // the controller may be in the middle of a transfer: keep the memory until it has stopped
            let end = cpu::Deadline::after_ms(50);
            while self.r8(self.output_stream + SD_CTL) & 2 != 0 && !end.expired() {}
            // reset the stream, so that nothing of the ring is fetched again
            self.w8(self.output_stream + SD_CTL, 1);
            let end = cpu::Deadline::after_ms(50);
            while self.r8(self.output_stream + SD_CTL) & 1 == 0 && !end.expired() {}
            self.w8(self.output_stream + SD_CTL, 0);
            let end = cpu::Deadline::after_ms(50);
            while self.r8(self.output_stream + SD_CTL) & 1 != 0 && !end.expired() {}
        }
    }
}

/// Starts the continuous output (48 kHz, 16 bit, stereo). Fed with `stream_push`, ended with `stream_stop`.
pub fn stream_start() -> Result<(), &'static str> {
    HDA.lock().as_mut().ok_or("no sound card")?.stream_start()
}

/// Queues interleaved stereo frames without waiting; returns how many frames were taken (the rest did not fit yet).
pub fn stream_push(samples: &[i16]) -> usize {
    HDA.lock().as_mut().map_or(0, |h| h.stream_push(samples))
}

/// How many frames `stream_push` would take now.
pub fn stream_room() -> usize {
    HDA.lock().as_mut().map_or(0, |h| h.stream_sync())
}

/// Waits until everything pushed has been played (at most 300 ms), so that a sound is not cut off by `stream_stop`.
pub fn stream_drain() {
    let end = cpu::Deadline::after_ms(300);
    while !end.expired() {
        let seen = interrupt::completions();
        let done = {
            let mut guard = HDA.lock();
            match guard.as_mut() {
                Some(h) => {
                    h.stream_sync();
                    h.ring.as_ref().is_none_or(|r| r.played >= r.written)
                }
                None => true,
            }
        };
        if done {
            break;
        }
        interrupt::wait(seen, 1);
    }
}

/// Waits until the stream has played another buffer (about 21 ms), at most `ticks` timer ticks: then there is room
/// for `stream_push` again. Without the interrupt it sleeps the whole time.
pub fn stream_wait(ticks: u64) {
    interrupt::wait(interrupt::completions(), ticks);
}

pub fn stream_stop() {
    if let Some(h) = HDA.lock().as_mut() {
        h.stream_stop();
    }
}
