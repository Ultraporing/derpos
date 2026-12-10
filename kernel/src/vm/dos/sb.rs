//! Sound Blaster 2.0 (ports 220h-22Fh, IRQ 7, DMA channel 1) with the 8237 DMA controller behind it: 8-bit mono
//! playback by single-cycle and auto-init DMA, direct DAC output, the time constant, the version and the test
//! commands that games use to find the card. The program is told through the BLASTER variable. Samples are read
//! from guest memory as the audio stream (or, without a sound card, the clock) asks for them, so the interrupts at
//! the end of every block come in real time.

use super::{Dos, Host};
use crate::cpu;
use alloc::collections::VecDeque;

const BASE: u16 = 0x220;
/// IRQ 7 is INT 0Fh.
pub(super) const IRQ_VECTOR: usize = 0x0F;
const OUTPUT_RATE: u64 = 48_000;

#[derive(Default)]
struct Channel {
    base_address: u16,
    base_count: u16,
    address: u16,
    count: u16,
    page: u8,
    auto_init: bool,
}

#[derive(Default)]
pub struct Sb {
    dma: Channel,
    /// 8237: the low/high flip-flop.
    flip: bool,
    reset: bool,
    output: VecDeque<u8>,
    /// A command that waits for more bytes: (command, bytes so far).
    pending: Option<(u8, [u8; 2], usize)>,
    pub speaker: bool,
    time_constant: u8,
    block: u32,
    /// Playback: bytes left in the block, auto-init, paused.
    pub playing: bool,
    remaining: u32,
    auto_init: bool,
    paused: bool,
    /// Resampling: source bytes per output frame in 1/48000 units, the accumulator and the current sample.
    acc: u64,
    current: i16,
    /// The interrupt line is high (until the program reads port 22Eh); a delivery waits; one is being served.
    pub line: bool,
    pub pending_irq: bool,
    pub in_service: bool,
    last_tsc: u64,
}

impl Sb {
    fn rate(&self) -> u64 {
        1_000_000 / (256 - self.time_constant as u64).max(1)
    }

    fn raise(&mut self) {
        if !self.line {
            self.line = true;
            self.pending_irq = true;
        }
    }

    fn command(&mut self, command: u8, data: &[u8; 2]) {
        match command {
            0x10 => {
                self.current = ((data[0] as i16) - 128) << 8;
            }
            0x14 | 0x91 | 0x1C | 0x90 => {
                let single = matches!(command, 0x14 | 0x91);
                self.remaining = if single { u16::from_le_bytes(*data) as u32 + 1 } else { self.block + 1 };
                self.auto_init = !single;
                self.playing = true;
                self.paused = false;
                self.acc = OUTPUT_RATE;
            }
            0x40 => self.time_constant = data[0],
            0x48 => self.block = u16::from_le_bytes(*data) as u32,
            0xD0 => self.paused = true,
            0xD4 => self.paused = false,
            0xDA => self.auto_init = false,
            0xD1 => self.speaker = true,
            0xD3 => self.speaker = false,
            0xD8 => self.output.push_back(if self.speaker { 0xFF } else { 0 }),
            0xE0 => self.output.push_back(!data[0]),
            0xE1 => {
                self.output.push_back(2);
                self.output.push_back(1);
            }
            0xF2 => self.raise(),
            _ => {}
        }
    }

    /// How many data bytes a command takes.
    fn arguments(command: u8) -> usize {
        match command {
            0x10 | 0x40 | 0xE0 => 1,
            0x14 | 0x48 | 0x91 => 2,
            _ => 0,
        }
    }
}

impl<H: Host> Dos<H> {
    pub(super) fn sb_in(&mut self, port: u16) -> Option<u32> {
        match port {
            0x02 => Some(self.sb.dma.address.to_le_bytes()[self.flip_next() as usize] as u32),
            0x03 => Some(self.sb.dma.count.to_le_bytes()[self.flip_next() as usize] as u32),
            0x83 => Some(self.sb.dma.page as u32),
            p if p == BASE + 0xA => Some(self.sb.output.pop_front().unwrap_or(0xFF) as u32),
            p if p == BASE + 0xC => Some(0x7F), // always ready for a command
            p if p == BASE + 0xE => {
                self.sb.line = false; // reading the status acknowledges the interrupt
                Some(if self.sb.output.is_empty() { 0x7F } else { 0xFF })
            }
            p if p == BASE + 0x6 => Some(0xFF),
            _ => None,
        }
    }

    fn flip_next(&mut self) -> bool {
        let high = self.sb.flip;
        self.sb.flip = !high;
        high
    }

    pub(super) fn sb_out(&mut self, port: u16, value: u8) -> bool {
        match port {
            0x02 => {
                let high = self.flip_next();
                let c = &mut self.sb.dma;
                let [low, hi] = c.address.to_le_bytes();
                c.address = u16::from_le_bytes(if high { [low, value] } else { [value, hi] });
                c.base_address = c.address;
            }
            0x03 => {
                let high = self.flip_next();
                let c = &mut self.sb.dma;
                let [low, hi] = c.count.to_le_bytes();
                c.count = u16::from_le_bytes(if high { [low, value] } else { [value, hi] });
                c.base_count = c.count;
            }
            0x83 => self.sb.dma.page = value,
            0x0C => self.sb.flip = false,
            0x0B => {
                if value & 3 == 1 {
                    self.sb.dma.auto_init = value & 0x10 != 0;
                }
            }
            0x0A => {}
            p if p == BASE + 0x6 => {
                if value == 0 && self.sb.reset {
                    let speaker = self.sb.speaker;
                    self.sb = Sb { speaker, ..Sb::default() };
                    self.sb.output.push_back(0xAA);
                }
                self.sb.reset = value == 1;
            }
            p if p == BASE + 0xC => {
                if let Some((command, mut data, got)) = self.sb.pending.take() {
                    data[got] = value;
                    if got + 1 == Sb::arguments(command) {
                        self.sb.command(command, &data);
                    } else {
                        self.sb.pending = Some((command, data, got + 1));
                    }
                } else if Sb::arguments(value) == 0 {
                    self.sb.command(value, &[0, 0]);
                } else {
                    self.sb.pending = Some((value, [0, 0], 0));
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
        if self.sb_irq_due() && self.machine.inject(self.timer.base + 7) {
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

    /// Reads the next sample byte through the DMA channel.
    fn sb_fetch(&mut self) -> Option<u8> {
        let c = &mut self.sb.dma;
        let physical = (c.page as usize) << 16 | c.address as usize;
        let byte = self.machine.memory.ram().get(physical).copied()?;
        let c = &mut self.sb.dma;
        c.address = c.address.wrapping_add(1);
        if c.count == 0 {
            // terminal count: auto-init channels start over
            if c.auto_init {
                c.address = c.base_address;
                c.count = c.base_count;
            } else {
                c.count = 0xFFFF;
            }
        } else {
            c.count -= 1;
        }
        Some(byte)
    }

    /// Adds `frames.len() / 2` stereo frames of the card's output to `frames` and advances the playback.
    pub(super) fn sb_render(&mut self, frames: &mut [i16]) {
        if !self.sb.playing && self.sb.current == 0 {
            return;
        }
        let rate = self.sb.rate();
        for frame in frames.chunks_exact_mut(2) {
            if self.sb.playing && !self.sb.paused {
                self.sb.acc += rate;
                while self.sb.acc >= OUTPUT_RATE && self.sb.playing {
                    self.sb.acc -= OUTPUT_RATE;
                    let Some(byte) = self.sb_fetch() else {
                        self.sb.playing = false;
                        break;
                    };
                    self.sb.current = ((byte as i16) - 128) << 8;
                    self.sb.remaining = self.sb.remaining.saturating_sub(1);
                    if self.sb.remaining == 0 {
                        self.sb.raise();
                        if self.sb.auto_init {
                            self.sb.remaining = self.sb.block + 1;
                        } else {
                            self.sb.playing = false;
                        }
                    }
                }
            }
            if self.sb.speaker {
                let sample = self.sb.current / 2;
                for s in frame.iter_mut() {
                    *s = (*s as i32 + sample as i32).clamp(-32768, 32767) as i16;
                }
            }
        }
    }
}
