//! Sound of the DOS machine: so far the PC speaker (PIT channel 2 gated by port 61h bits 0 and 1), a square wave in
//! the host's audio stream. The stream is started when a program first switches the speaker on and is fed whenever
//! the machine looks at the host (every few milliseconds).

use super::{Dos, Host};

const PIT_HZ: u64 = 1_193_182;
const AMPLITUDE: i16 = 3000;
/// At most this many frames per look (the host asks for what fits).
const BATCH: usize = 4096;

#[derive(Default)]
pub struct Audio {
    pub divisor: u32,
    pub access: u8,
    pub high_next: bool,
    low: u8,
    /// The stream is running on the host.
    started: bool,
    failed: bool,
    /// Position inside the square wave, in 1/65536 of a cycle.
    phase: u32,
}

impl<H: Host> Dos<H> {
    /// A byte for the divisor of channel 2.
    pub(super) fn speaker_divisor(&mut self, value: u8) {
        let audio = &mut self.audio;
        let access = if audio.access == 0 { 3 } else { audio.access };
        let divisor = match (access, audio.high_next) {
            (1, _) => Some(value as u32),
            (2, _) => Some((value as u32) << 8),
            (_, false) => {
                audio.low = value;
                audio.high_next = true;
                None
            }
            (_, true) => {
                audio.high_next = false;
                Some(audio.low as u32 | (value as u32) << 8)
            }
        };
        if let Some(divisor) = divisor {
            audio.divisor = if divisor == 0 { 65536 } else { divisor };
        }
    }

    fn speaker_on(&self) -> bool {
        self.timer.speaker & 3 == 3 && self.audio.divisor > 1
    }

    /// Port 61h changed: the first time the speaker is on, the host stream starts.
    pub(super) fn speaker_changed(&mut self) {
        if self.speaker_on() && !self.audio.started && !self.audio.failed {
            if self.host.audio_start() {
                self.audio.started = true;
            } else {
                self.audio.failed = true;
            }
        }
    }

    fn audio_try_start(&mut self) {
        if !self.audio.started && !self.audio.failed {
            if self.host.audio_start() {
                self.audio.started = true;
            } else {
                self.audio.failed = true;
            }
        }
    }

    /// Feeds the host's stream with as many frames as fit: the speaker's wave, the AdLib and the Sound Blaster. Without
    /// a sound card the Sound Blaster still plays by the clock, so that programs get their interrupts.
    pub(super) fn audio_pump(&mut self) {
        self.sb_input_pump();
        // a recording needs no output stream: the clock paces it
        if self.opl.keyed || self.midi.synth.keyed || (self.sb.playing && !self.sb.recording) {
            self.audio_try_start();
        }
        let wanted = if self.audio.started {
            self.host.audio_room().min(BATCH)
        } else if self.sb.playing {
            self.sb_clock_frames()
        } else {
            return;
        };
        if wanted == 0 {
            return;
        }
        let step = if self.speaker_on() { ((PIT_HZ * 65536) / (self.audio.divisor as u64 * 48_000)) as u32 } else { 0 };
        let mut frames = alloc::vec![0i16; wanted * 2];
        let regs = core::mem::take(&mut self.opl.regs);
        self.opl.synth.render(&regs, &mut frames);
        self.opl.regs = regs;
        let fm = self.sb.fm_gain();
        for frame in frames.chunks_exact_mut(2) {
            for (sample, gain) in frame.iter_mut().zip(fm) {
                *sample = (*sample as i32 * gain / 1024) as i16;
            }
        }
        if step != 0 {
            for frame in frames.chunks_exact_mut(2) {
                self.audio.phase = self.audio.phase.wrapping_add(step) & 0xFFFF;
                let sample = if self.audio.phase < 32768 { AMPLITUDE } else { -AMPLITUDE };
                frame[0] = frame[0].saturating_add(sample);
                frame[1] = frame[1].saturating_add(sample);
            }
        } else {
            self.audio.phase = 0;
        }
        self.sb_render(&mut frames);
        // the card's mixer calls registers 34h/35h the MIDI volume, the AdLib's and the synthesizer's alike
        self.midi.synth.render(&mut frames, fm);
        if self.audio.started {
            self.host.audio_push(&frames);
        }
    }

    pub(super) fn audio_end(&mut self) {
        self.sb_input_end();
        if self.audio.started {
            self.host.audio_stop();
            self.audio.started = false;
        }
    }
}
