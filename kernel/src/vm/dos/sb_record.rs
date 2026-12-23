//! Recording through the Sound Blaster (DSP 24h, 2Ch, 98h, 99h and the SB16's Bxh/Cxh with bit 3): the card writes
//! samples into the program's memory by DMA at the rate it asked for. The microphone is only used when the user
//! allowed it (`dos -m`); without it the program records silence, with the interrupts it waits for.

use super::{Dos, Host};
use crate::cpu;

/// At most this many input frames wait (a third of a second); older ones are dropped.
const BACKLOG: usize = 16_000;

impl<H: Host> Dos<H> {
    /// Opens the host's microphone when the card records and takes what has arrived. It stays open for a second
    /// after the last block, so that a program recording block after block does not open it anew each time.
    pub(super) fn sb_input_pump(&mut self) {
        let recording = self.sb.playing && self.sb.recording;
        if recording {
            if !core::mem::replace(&mut self.sb.listening, true) {
                self.sb.microphone = self.host.record_start();
            }
            self.sb.heard = cpu::rdtsc();
        } else if self.sb.listening && cpu::rdtsc().wrapping_sub(self.sb.heard) > cpu::tsc_per_second() {
            self.sb_input_end();
        }
        if self.sb.microphone {
            self.host.record_take(&mut self.sb.input);
            let keep = if recording { BACKLOG } else { 0 };
            let excess = self.sb.input.len().saturating_sub(keep);
            self.sb.input.drain(..excess);
        }
    }

    /// Closes the microphone, if it is open.
    pub(super) fn sb_input_end(&mut self) {
        if core::mem::take(&mut self.sb.microphone) {
            self.host.record_stop();
        }
        self.sb.listening = false;
        self.sb.input.clear();
    }

    /// Writes one sample (signed 16 bit) by DMA in the format of the transfer.
    fn sb_store(&mut self, sample: i16) -> Option<()> {
        let sb = &self.sb;
        let (sixteen, signed) = (sb.sixteen, sb.signed);
        let raw = match (sixteen, signed) {
            (false, false) => ((sample >> 8) + 128) as u16,
            (false, true) => (sample >> 8) as u16,
            (true, false) => sample as u16 ^ 0x8000,
            (true, true) => sample as u16,
        };
        let (at, bytes) = self.dma.transfer(if sixteen { 5 } else { 1 });
        self.linear(at, bytes)?.copy_from_slice(&raw.to_le_bytes()[..bytes]);
        Some(())
    }

    /// The record side of one output frame: takes an input frame and stores the samples the rate asks for.
    pub(super) fn sb_record_frame(&mut self, rate: u64, output_rate: u64) {
        let input = self.sb.input.pop_front().unwrap_or(0);
        self.sb.acc += rate;
        while self.sb.acc >= output_rate && self.sb.playing {
            self.sb.acc -= output_rate;
            let channels = if self.sb.stereo { 2 } else { 1 };
            for _ in 0..channels {
                if !self.sb.playing {
                    break;
                }
                if self.sb_store(input).is_none() {
                    self.sb.playing = false;
                    break;
                }
                self.sb.count_sample();
            }
        }
    }
}
