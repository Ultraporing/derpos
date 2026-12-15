//! The tone generator of the OPL2 in integer arithmetic: nine channels of two operators (modulator and carrier),
//! sine and its three variants, an envelope in steps of 0.1875 dB (attack, decay, sustain, release), feedback and the
//! two connections (FM and additive). With tremolo, vibrato and key scale level (approximated) and the rhythm section
//! (register BDh: bass drum, snare, tom-tom, cymbal and hi-hat on channels 6-8, the noisy ones approximated by an
//! operator's envelope on noise); no key scale rate, but the pitch and the instrument character are right, so that
//! game music is recognisable.

use alloc::vec::Vec;

/// Register offsets of the 18 operators (the position inside the 0x20.. register blocks).
const OFFSETS: [usize; 18] = [0, 1, 2, 3, 4, 5, 8, 9, 10, 11, 12, 13, 16, 17, 18, 19, 20, 21];
/// Frequency multipliers of the MULT field, in halves.
const MULT: [u32; 16] = [1, 2, 4, 6, 8, 10, 12, 14, 16, 18, 20, 20, 24, 24, 30, 30];
/// Key scale level of the upper four bits of the frequency number, in 0.75 dB.
const KSL: [i32; 16] = [0, 32, 40, 45, 48, 51, 53, 55, 56, 58, 59, 60, 61, 62, 63, 64];
/// Attenuation units (0.1875 dB): the silent level.
const SILENT: i32 = 511;

#[derive(Clone, Copy, PartialEq, Default)]
enum Stage {
    #[default]
    Off,
    Attack,
    Decay,
    Sustain,
    Release,
}

#[derive(Clone, Copy, Default)]
struct Operator {
    phase: u32,
    /// Attenuation of the envelope in 1/65536 units.
    level: i32,
    stage: Stage,
    out: [i32; 2],
}

pub struct Synth {
    sine: Vec<i16>, // a quarter wave: 256 entries, Q15
    power: [i32; 32],
    ops: [Operator; 18],
    keyed: [bool; 9],
    /// The rhythm instruments keyed (bits 0-4 of BDh) and the noise generator (a 23-bit LFSR).
    drums: u8,
    noise: u32,
    /// Frames since the start: the phase of the tremolo (3.7 Hz) and the vibrato (6.1 Hz).
    lfo: u32,
}

impl Default for Synth {
    fn default() -> Synth {
        Synth::new()
    }
}

impl Synth {
    pub fn new() -> Synth {
        // sin(n * 2pi / 1024) by the recurrence s[n+1] = 2 cos(w) s[n] - s[n-1], in Q30
        let (c2, mut previous, mut current) = (2i64 * 1_073_721_000, 0i64, 6_588_397i64);
        let mut sine = Vec::with_capacity(256);
        sine.push(0);
        for _ in 1..256 {
            sine.push(((current >> 15).min(32767)) as i16);
            let next = ((c2 * current) >> 30) - previous;
            previous = current;
            current = next;
        }
        // 2^(-i/32) in Q15 by repeated multiplication with 2^(-1/32)
        let mut power = [0i32; 32];
        let mut value = 32767i64 << 15;
        for slot in power.iter_mut() {
            *slot = (value >> 15) as i32;
            value = (value * 1_050_500_000) >> 30; // 0.97857 in Q30
        }
        Synth { sine, power, ops: [Operator::default(); 18], keyed: [false; 9], drums: 0, noise: 1, lfo: 0 }
    }

    fn wave(&self, form: u8, phase: i32) -> i32 {
        let p = (phase & 0x3FF) as usize;
        let value = |p: usize| -> i32 {
            let quarter = p & 255;
            let v = match p >> 8 & 1 {
                0 => self.sine[quarter] as i32,
                _ => self.sine[255 - quarter] as i32 + (if quarter == 0 { 32767 - self.sine[255] as i32 } else { 0 }),
            };
            if p & 512 != 0 { -v } else { v }
        };
        let v = value(p);
        match form & 3 {
            0 => v,
            1 => v.max(0),
            2 => v.abs(),
            _ => {
                if p & 256 == 0 {
                    v.abs()
                } else {
                    0
                }
            }
        }
    }

    /// 32767 * 2^(-attenuation / 32), the amplitude at an attenuation in 0.1875 dB units.
    fn amplitude(&self, attenuation: i32) -> i32 {
        let a = attenuation.clamp(0, SILENT);
        if a >= SILENT { 0 } else { self.power[(a & 31) as usize] >> (a >> 5) }
    }

    /// Per-sample change of the attenuation (Q16) for a rate 1..15 of decay/release (time in ms for the whole range).
    fn slope(rate: u8, attack: bool) -> i32 {
        if rate == 0 {
            return 0;
        }
        let rate = rate as u32;
        let ms = if attack {
            if rate >= 15 { 1 } else { 2826 >> ((rate - 1) / 2) } // 0 to full volume
        } else {
            (39280u64 >> ((rate - 1) / 3)).max(2) as u32 // full range down
        };
        ((SILENT as u64 * 65536) / (ms as u64 * 48)).max(1) as i32
    }

    /// A register write (index `reg`) of the OPL2; `regs` already holds the new value.
    pub fn changed(&mut self, regs: &[u8], reg: usize) {
        if reg == 0xBD {
            let keys = if regs[0xBD] & 0x20 != 0 { regs[0xBD] & 0x1F } else { 0 };
            // bit 4 bass drum (both operators of channel 6), 3 snare, 2 tom-tom, 1 cymbal, 0 hi-hat
            let operators: [&[usize]; 5] = [&[13], &[17], &[14], &[16], &[12, 15]];
            for (bit, ops) in operators.iter().enumerate() {
                let (now, was) = (keys >> bit & 1 != 0, self.drums >> bit & 1 != 0);
                for &op in ops.iter() {
                    if now && !was {
                        self.ops[op] = Operator { stage: Stage::Attack, level: SILENT << 16, ..Operator::default() };
                    } else if !now && was && self.ops[op].stage != Stage::Off {
                        self.ops[op].stage = Stage::Release;
                    }
                }
            }
            self.drums = keys;
        }
        if (0xB0..0xB9).contains(&reg) {
            let channel = reg - 0xB0;
            let on = regs[reg] & 0x20 != 0;
            if on && !self.keyed[channel] {
                for op in [channel / 3 * 6 + channel % 3, channel / 3 * 6 + channel % 3 + 3] {
                    self.ops[op] = Operator { stage: Stage::Attack, level: SILENT << 16, ..Operator::default() };
                }
            } else if !on && self.keyed[channel] {
                for op in [channel / 3 * 6 + channel % 3, channel / 3 * 6 + channel % 3 + 3] {
                    if self.ops[op].stage != Stage::Off {
                        self.ops[op].stage = Stage::Release;
                    }
                }
            }
            self.keyed[channel] = on;
        }
    }

    pub fn active(&self) -> bool {
        self.ops.iter().any(|o| o.stage != Stage::Off)
    }

    fn operator(&mut self, regs: &[u8], index: usize, modulation: i32, feedback: u8) -> i32 {
        let off = OFFSETS[index];
        let channel = index / 6 * 3 + index % 3;
        let (a20, a40, a60, a80) = (regs[0x20 + off], regs[0x40 + off], regs[0x60 + off], regs[0x80 + off]);
        let waves = regs[1] & 0x20 != 0;
        let form = if waves { regs[0xE0 + off] } else { 0 };
        let fnum = regs[0xA0 + channel] as u32 | ((regs[0xB0 + channel] & 3) as u32) << 8;
        let block = (regs[0xB0 + channel] >> 2 & 7) as u32;
        let mut step = ((fnum << block) * MULT[(a20 & 15) as usize] / 2) as u64 * 4143 / 4000;
        // the low frequency oscillators: a triangle each, -1.0 to 1.0 in Q8 for the vibrato, 0 to 1.0 for the tremolo
        let triangle = |period: u32| -> i32 {
            let x = (self.lfo % period) as i64 * 1024 / period as i64;
            (if x < 512 { x * 2 - 512 } else { 1536 - x * 2 }) as i32 / 2 // -256..256
        };
        if a20 & 0x40 != 0 {
            let depth = if regs[0xBD] & 0x40 != 0 { 8 } else { 4 }; // 0.8% or 0.4% at the peak, in 1/1024
            step = (step as i64 + step as i64 * (triangle(7869) as i64 * depth / 256) / 1024) as u64;
        }
        let tremolo = if a20 & 0x80 != 0 {
            let depth = if regs[0xBD] & 0x80 != 0 { 26 } else { 5 };
            (triangle(12973) + 256) * depth / 512
        } else {
            0
        };
        let ksl = if a40 >> 6 == 0 {
            0
        } else {
            let base = (KSL[(fnum >> 6) as usize] - 8 * (7 - block as i32)).max(0) * 4;
            base >> [31, 1, 2, 0][(a40 >> 6) as usize]
        };
        let sustained = a20 & 0x20 != 0;
        let sustain_level = (a80 >> 4) as i32 * 16 * 65536;
        let mut op = self.ops[index];
        match op.stage {
            Stage::Off => return 0,
            Stage::Attack => {
                op.level -= Synth::slope(a60 >> 4, true);
                if a60 >> 4 == 0 {
                    op.level = SILENT << 16; // rate 0: never starts
                } else if op.level <= 0 {
                    op.level = 0;
                    op.stage = Stage::Decay;
                }
            }
            Stage::Decay => {
                op.level += Synth::slope(a60 & 15, false);
                if op.level >= sustain_level {
                    op.level = sustain_level;
                    op.stage = if sustained { Stage::Sustain } else { Stage::Release };
                }
            }
            Stage::Sustain => {}
            Stage::Release => {
                op.level += Synth::slope(a80 & 15, false).max(if a80 & 15 == 0 { 0 } else { 1 });
                if op.level >= SILENT << 16 {
                    op = Operator::default();
                    self.ops[index] = op;
                    return 0;
                }
            }
        }
        op.phase = op.phase.wrapping_add(step as u32) & 0xFFFFF;
        let mod_in = modulation + if feedback != 0 { (op.out[0] + op.out[1]) >> (9 - feedback as i32) } else { 0 };
        let wave = self.wave(form, (op.phase >> 10) as i32 + mod_in);
        let attenuation = (op.level >> 16) + (a40 & 63) as i32 * 4 + ksl + tremolo;
        let out = (wave * self.amplitude(attenuation)) >> 18;
        op.out = [out, op.out[0]];
        self.ops[index] = op;
        out
    }

    /// One sample of the rhythm section (channels 6-8 in rhythm mode).
    fn drums(&mut self, regs: &[u8]) -> i32 {
        // the noise: a 23-bit LFSR with taps 23 and 14, one step per sample
        let bit = (self.noise ^ self.noise >> 14) & 1;
        self.noise = (self.noise >> 1 | bit << 22) & 0x7F_FFFF;
        let noisy = |out: i32, flip: bool| if flip { -out } else { out };
        let n = self.noise & 1 != 0;
        // bass drum: channel 6 as a normal two-operator voice, twice as loud
        let c6 = regs[0xC6];
        let modulator = self.operator(regs, 12, 0, c6 >> 1 & 7);
        let bass = if c6 & 1 == 0 { self.operator(regs, 15, modulator, 0) } else { self.operator(regs, 15, 0, 0) };
        let hihat = self.operator(regs, 13, 0, 0);
        let tom = self.operator(regs, 14, 0, 0);
        let snare = self.operator(regs, 16, 0, 0);
        let cymbal = self.operator(regs, 17, 0, 0);
        bass * 2 + tom + noisy(hihat, n) + noisy(snare, n && self.noise & 2 != 0) + noisy(cymbal, !n)
    }

    /// Adds `frames` stereo frames (at 48 kHz) of the nine channels to `buffer`.
    pub fn render(&mut self, regs: &[u8], buffer: &mut [i16]) {
        if !self.active() {
            return;
        }
        for frame in buffer.chunks_exact_mut(2) {
            self.lfo = self.lfo.wrapping_add(1);
            let mut sum = 0i32;
            let rhythm = regs[0xBD] & 0x20 != 0;
            if rhythm {
                sum += self.drums(regs);
            }
            for channel in 0..if rhythm { 6 } else { 9 } {
                let (m, c) = (channel / 3 * 6 + channel % 3, channel / 3 * 6 + channel % 3 + 3);
                let c0 = regs[0xC0 + channel];
                let feedback = c0 >> 1 & 7;
                let modulator = self.operator(regs, m, 0, feedback);
                sum += if c0 & 1 == 0 {
                    self.operator(regs, c, modulator, 0)
                } else {
                    modulator + self.operator(regs, c, 0, 0)
                };
            }
            let mixed = (sum * 3).clamp(-20000, 20000);
            for s in frame.iter_mut() {
                *s = (*s as i32 + mixed).clamp(-32768, 32767) as i16;
            }
        }
    }
}
