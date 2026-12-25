//! Sound Blaster 16 (ports 220h-22Fh, IRQ 7, 8-bit DMA channel 1 and 16-bit channel 5 of the 8237 controllers in
//! `dma.rs`, DSP 4.05): 8- and 16-bit, mono and stereo, signed and unsigned playback by single-cycle and auto-init
//! DMA (the SB 2.0 commands and the SB16 Bxh/Cxh ones), the output rate (41h) or time constant, direct DAC output,
//! Creative ADPCM (`sb_adpcm.rs`), recording (`sb_record.rs`), the mixer (`sb_mixer.rs`), and the version and test
//! commands that games use to find the card. The program is told through the BLASTER variable. Samples are read from
//! guest memory as the
//! audio stream (or, without a sound card, the clock) asks for them, so the interrupts at the end of every block
//! come in real time.

use super::midi_synth::Port;
use super::sb_adpcm::{Adpcm, Packing};
use super::{Dos, Host};
use crate::cpu;
use alloc::collections::VecDeque;
use alloc::vec::Vec;

const BASE: u16 = 0x220;
/// IRQ 7 is INT 0Fh.
pub(super) const IRQ_VECTOR: usize = 0x0F;
const OUTPUT_RATE: u64 = 48_000;

#[derive(Default)]
pub struct Sb {
    reset: bool,
    output: VecDeque<u8>,
    /// A command that waits for more bytes: (command, bytes so far, how many).
    pending: Option<(u8, [u8; 3], usize)>,
    pub speaker: bool,
    /// MIDI bytes the DSP was given to send, and its UART mode.
    midi_out: Vec<u8>,
    midi_uart: bool,
    time_constant: u8,
    /// The output rate of command 41h, which wins over the time constant.
    rate: Option<u32>,
    block: u32,
    /// Playback: samples left in the block, auto-init, paused; what the samples are.
    pub playing: bool,
    remaining: u32,
    auto_init: bool,
    paused: bool,
    pub(super) sixteen: bool,
    pub(super) stereo: bool,
    pub(super) signed: bool,
    /// The transfer is ADPCM; or it records.
    adpcm: Option<Adpcm>,
    pub(super) recording: bool,
    /// The host's side of a recording: asked for (and when last used), given, and the frames that arrived.
    pub(super) listening: bool,
    pub(super) heard: u64,
    pub(super) microphone: bool,
    pub(super) input: VecDeque<i16>,
    /// Resampling: the accumulator in 1/48000 units and the current left and right samples.
    pub(super) acc: u64,
    current: [i16; 2],
    /// The 8-bit and 16-bit interrupt lines are high (until 22Eh or 22Fh is read); a delivery waits; one is served.
    pub line: bool,
    pub(super) line16: bool,
    pub pending_irq: bool,
    pub in_service: bool,
    last_tsc: u64,
    pub(super) mixer_index: u8,
    pub(super) mixer: Vec<u8>,
}

impl Sb {
    /// Sample frames per second.
    fn rate(&self) -> u64 {
        match self.rate {
            Some(rate) => rate.clamp(4000, 48_000) as u64,
            // SB Pro stereo: the time constant counts the samples of both sides
            None => 1_000_000 / (256 - self.time_constant as u64).max(1) >> self.stereo as u32,
        }
    }

    fn raise(&mut self, sixteen: bool) {
        let line = if sixteen { &mut self.line16 } else { &mut self.line };
        if !*line {
            *line = true;
            self.pending_irq = true;
        }
    }

    /// Starts a DMA transfer of `length` samples (each channel's sample counts).
    fn start(&mut self, length: u32, auto_init: bool, sixteen: bool, stereo: bool, signed: bool) {
        if auto_init {
            self.block = length - 1; // a single-cycle length leaves the auto-init block (48h) alone
        }
        self.remaining = length;
        self.auto_init = auto_init;
        self.sixteen = sixteen;
        self.stereo = stereo;
        self.signed = signed;
        self.adpcm = None;
        self.recording = false;
        self.playing = true;
        self.paused = false;
        self.acc = OUTPUT_RATE;
    }

    fn start_record(&mut self, length: u32, auto_init: bool, sixteen: bool, stereo: bool, signed: bool) {
        self.start(length, auto_init, sixteen, stereo, signed);
        self.recording = true;
        self.current = [0; 2];
    }

    /// An ADPCM transfer of `length` bytes; the first byte of a transfer with `reference` is the first sample.
    fn start_adpcm(&mut self, length: u32, auto_init: bool, packing: Packing, reference: bool) {
        self.start(length, auto_init, false, false, false);
        self.adpcm = Some(Adpcm::new(packing, reference));
    }

    /// A transferred sample (ADPCM: byte) is done: the end of the block raises the interrupt (and starts over in
    /// auto-init).
    pub(super) fn count_sample(&mut self) {
        self.remaining = self.remaining.saturating_sub(1);
        if self.remaining == 0 {
            self.raise(self.sixteen);
            if self.auto_init {
                self.remaining = self.block + 1;
            } else {
                self.playing = false;
            }
        }
    }

    fn command(&mut self, command: u8, data: &[u8; 3]) {
        let word = |at: usize| u16::from_le_bytes([data[at], data[at + 1]]) as u32;
        match command {
            0x10 => self.current = [((data[0] as i16) - 128) << 8; 2],
            // the SB 2.0/Pro commands: stereo when the SB Pro mixer says so (register 0Eh, bit 1)
            0x14 => self.start(word(0) + 1, false, false, self.pro_stereo(), false),
            // high speed, single cycle: the length is the block size of 48h
            0x91 => {
                let block = self.block + 1;
                self.start(block, false, false, self.pro_stereo(), false)
            }
            0x1C | 0x90 => {
                let block = self.block + 1;
                self.start(block, true, false, self.pro_stereo(), false)
            }
            // SB16: Bxh 16-bit, Cxh 8-bit; bit 3 records, bit 2 auto-init
            0xB0..=0xCF => {
                let mode = data[0];
                let (length, auto, sixteen) = (word(1) + 1, command & 4 != 0, command < 0xC0);
                let (stereo, signed) = (mode & 0x20 != 0, mode & 0x10 != 0);
                if command & 0x08 == 0 {
                    self.start(length, auto, sixteen, stereo, signed)
                } else {
                    self.start_record(length, auto, sixteen, stereo, signed)
                }
            }
            // ADPCM: 4, 2.6 and 2 bits, single-cycle (with or without reference byte) and auto-init (with one)
            0x74..=0x77 | 0x16 | 0x17 => {
                let packing = match command {
                    0x74 | 0x75 => Packing::Four,
                    0x76 | 0x77 => Packing::Three,
                    _ => Packing::Two,
                };
                self.start_adpcm(word(0) + 1, false, packing, command & 1 != 0)
            }
            0x7D | 0x7F | 0x1F => {
                let packing = match command {
                    0x7D => Packing::Four,
                    0x7F => Packing::Three,
                    _ => Packing::Two,
                };
                self.start_adpcm(self.block + 1, true, packing, true)
            }
            // recording: one sample at once (silence: there is no transfer), and by DMA (the SB Pro's mono)
            0x20 => self.output.push_back(0x80),
            0x24 => self.start_record(word(0) + 1, false, false, false, false),
            0x99 => {
                let block = self.block + 1;
                self.start_record(block, false, false, false, false)
            }
            0x2C | 0x98 => {
                let block = self.block + 1;
                self.start_record(block, true, false, false, false)
            }
            // MIDI out: one byte (38h); the UART modes (34h-37h) send every byte after them until the DSP is reset
            0x38 => self.midi_out.push(data[0]),
            0x34..=0x37 => self.midi_uart = true,
            0x40 => {
                self.time_constant = data[0];
                self.rate = None;
            }
            // the rate comes high byte first
            0x41 | 0x42 => self.rate = Some(u16::from_be_bytes([data[0], data[1]]) as u32),
            0x48 => self.block = word(0),
            0xD0 | 0xD5 => self.paused = true,
            0xD4 | 0xD6 => self.paused = false,
            0xD9 | 0xDA => self.auto_init = false,
            0xD1 => self.speaker = true,
            0xD3 => self.speaker = false,
            0xD8 => self.output.push_back(if self.speaker { 0xFF } else { 0 }),
            0xE0 => self.output.push_back(!data[0]),
            0xE1 => {
                self.output.push_back(4);
                self.output.push_back(5);
            }
            0xF2 => self.raise(false),
            0xF3 => self.raise(true),
            _ => {}
        }
    }

    /// How many data bytes a command takes.
    fn arguments(command: u8) -> usize {
        match command {
            0x10 | 0x38 | 0x40 | 0xE0 => 1,
            0x14 | 0x16 | 0x17 | 0x24 | 0x41 | 0x42 | 0x48 | 0x74..=0x77 => 2,
            0xB0..=0xCF => 3,
            _ => 0,
        }
    }
}

impl<H: Host> Dos<H> {
    pub(super) fn sb_in(&mut self, port: u16) -> Option<u32> {
        match port {
            p if p == BASE + 0xA => Some(self.sb.output.pop_front().unwrap_or(0xFF) as u32),
            p if p == BASE + 0xC => Some(0x7F), // always ready for a command
            p if p == BASE + 0xE => {
                self.sb.line = false; // reading the status acknowledges the interrupt
                Some(if self.sb.output.is_empty() { 0x7F } else { 0xFF })
            }
            p if p == BASE + 0xF => {
                self.sb.line16 = false; // the 16-bit interrupt's acknowledge
                Some(0xFF)
            }
            p if p == BASE + 0x4 => Some(self.sb.mixer_index as u32),
            p if p == BASE + 0x5 => Some(self.sb.mixer_read() as u32),
            p if p == BASE + 0x6 => Some(0xFF),
            _ => None,
        }
    }

    pub(super) fn sb_out(&mut self, port: u16, value: u8) -> bool {
        match port {
            p if p == BASE + 0x6 => {
                if value == 0 && self.sb.reset {
                    // the mixer keeps its settings
                    let speaker = self.sb.speaker;
                    let mixer = core::mem::take(&mut self.sb.mixer);
                    let (listening, microphone, heard) = (self.sb.listening, self.sb.microphone, self.sb.heard);
                    if self.sb.midi_uart {
                        self.midi.synth.silence(); // the reset ends the UART mode and its notes
                    }
                    self.midi.synth.restart(Port::Dsp);
                    self.sb = Sb { speaker, mixer, listening, microphone, heard, ..Sb::default() };
                    self.sb.output.push_back(0xAA);
                }
                self.sb.reset = value == 1;
            }
            p if p == BASE + 0x4 => self.sb.mixer_index = value,
            p if p == BASE + 0x5 => self.sb.mixer_write(value),
            p if p == BASE + 0xC => {
                if self.sb.midi_uart {
                    self.midi.synth.receive(Port::Dsp, value);
                } else if let Some((command, mut data, got)) = self.sb.pending.take() {
                    data[got] = value;
                    if got + 1 == Sb::arguments(command) {
                        self.sb.command(command, &data);
                    } else {
                        self.sb.pending = Some((command, data, got + 1));
                    }
                } else if Sb::arguments(value) == 0 {
                    self.sb.command(value, &[0; 3]);
                } else {
                    self.sb.pending = Some((value, [0; 3], 0));
                }
                for byte in core::mem::take(&mut self.sb.midi_out) {
                    self.midi.synth.receive(Port::Dsp, byte);
                }
            }
            _ => return false,
        }
        true
    }

    /// Port 20h: the end of an interrupt.
    pub(super) fn sb_eoi(&mut self) {
        self.sb.in_service = false;
    }

    /// Is the Sound Blaster interrupt waiting for delivery (hooked, unmasked, not being served)?
    pub(super) fn sb_irq_due(&mut self) -> bool {
        self.sb.pending_irq && !self.sb.in_service && self.timer.mask & 0x80 == 0 && self.hooked_irq7()
    }

    fn hooked_irq7(&mut self) -> bool {
        self.hooked(IRQ_VECTOR, super::timer::DEFAULT_IRET)
    }

    pub(super) fn sb_deliver(&mut self) {
        if self.sb_irq_due() && self.raise(7) {
            self.sb.pending_irq = false;
            self.sb.in_service = true;
        }
    }

    /// Output frames the playback needs now when no stream asks: by the clock.
    pub(super) fn sb_clock_frames(&mut self) -> usize {
        let now = cpu::rdtsc();
        let last = core::mem::replace(&mut self.sb.last_tsc, now);
        if last == 0 {
            return 0;
        }
        ((now - last) as u128 * OUTPUT_RATE as u128 / cpu::tsc_per_second().max(1) as u128).min(4096) as usize
    }

    /// Reads the next sample through DMA: a byte on channel 1 or a word on channel 5, as a signed 16-bit value.
    fn sb_fetch(&mut self) -> Option<i16> {
        let channel = if self.sb.sixteen { 5 } else { 1 };
        let (at, bytes) = self.dma.transfer(channel);
        let raw = self.linear(at, bytes)?.iter().rev().fold(0u16, |v, &b| v << 8 | b as u16);
        let sb = &self.sb;
        Some(match (sb.sixteen, sb.signed) {
            (false, false) => ((raw as u8 as i16) - 128) << 8,
            (false, true) => (raw as u8 as i8 as i16) << 8,
            (true, false) => (raw ^ 0x8000) as i16,
            (true, true) => raw as i16,
        })
    }

    /// The next sample of the block.
    fn sb_next(&mut self) -> Option<i16> {
        if self.sb.adpcm.is_some() {
            return self.sb_next_adpcm();
        }
        let Some(sample) = self.sb_fetch() else {
            self.sb.playing = false;
            return None;
        };
        self.sb.count_sample();
        Some(sample)
    }

    /// The next decoded sample: a byte is fetched when the last one's are used up. The block ends with its last sample.
    fn sb_next_adpcm(&mut self) -> Option<i16> {
        if self.sb.adpcm.as_ref()?.empty() {
            let (at, bytes) = self.dma.transfer(1);
            let Some(byte) = self.linear(at, bytes).map(|b| b[0]) else {
                self.sb.playing = false;
                return None;
            };
            self.sb.adpcm.as_mut()?.feed(byte);
        }
        let decoder = self.sb.adpcm.as_mut()?;
        let (sample, byte_done) = (decoder.pop()?, decoder.empty());
        if byte_done {
            self.sb.count_sample();
        }
        Some(((sample as i16) - 128) << 8)
    }

    /// Adds `frames.len() / 2` stereo frames of the card's output to `frames` and advances the playback.
    pub(super) fn sb_render(&mut self, frames: &mut [i16]) {
        if !self.sb.playing && self.sb.current == [0; 2] {
            return;
        }
        let rate = self.sb.rate();
        let gain = self.sb.gain();
        for frame in frames.chunks_exact_mut(2) {
            if self.sb.recording {
                if self.sb.playing && !self.sb.paused {
                    self.sb_record_frame(rate, OUTPUT_RATE);
                }
                continue;
            }
            if self.sb.playing && !self.sb.paused {
                self.sb.acc += rate;
                while self.sb.acc >= OUTPUT_RATE && self.sb.playing {
                    self.sb.acc -= OUTPUT_RATE;
                    let Some(left) = self.sb_next() else { break };
                    let right = if self.sb.stereo && self.sb.playing { self.sb_next().unwrap_or(left) } else { left };
                    self.sb.current = [left, right];
                }
            }
            if self.sb.speaker {
                for ((s, sample), gain) in frame.iter_mut().zip(self.sb.current).zip(gain) {
                    *s = (*s as i32 + sample as i32 * gain / 2048).clamp(-32768, 32767) as i16;
                }
            }
        }
    }
}
