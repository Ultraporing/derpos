//! A small synthesizer for General MIDI in integer arithmetic: 32 voices of simple waveforms with an envelope,
//! chosen by the instrument's family, and noise or a falling tone for the drums of channel 10. Notes, velocity,
//! program, channel volume, expression, pan, sustain pedal and pitch bend are followed; system exclusive messages are
//! skipped. Meant to make a game's music recognisable, not to sound like a sound module.
//!
//! The bytes are the guest's: every value is masked to its range and the voices are a fixed number.

const VOICES: usize = 32;
const DRUMS: usize = 9;
/// Full level of an envelope (Q16).
const FULL: u32 = 1 << 16;
/// Phase steps (2^32 is one cycle) of the notes 120-131 at 48 kHz; lower octaves halve them.
const TOP_OCTAVE: [u64; 12] = [
    749_115_498,
    793_660_223,
    840_853_680,
    890_853_480,
    943_826_383,
    999_949_219,
    1_059_409_297,
    1_122_405_100,
    1_189_146_730,
    1_259_857_486,
    1_334_772_953,
    1_414_142_544,
];
/// The loudest a voice gets in the output.
const AMPLITUDE: i64 = 5000;

#[derive(Clone, Copy, Default, PartialEq)]
enum Wave {
    #[default]
    Triangle,
    Square,
    Saw,
    Noise,
}

#[derive(Clone, Copy, Default)]
struct Voice {
    /// Not finished: it sounds. `held`: the key is down, or the pedal holds it.
    on: bool,
    held: bool,
    key_down: bool,
    channel: u8,
    note: u8,
    velocity: u8,
    wave: Wave,
    phase: u32,
    step: u32,
    level: u32,
    /// How much of the level goes each frame (in 1/65536): while held, and after the release.
    decay: u32,
    release: u32,
    age: u32,
}

#[derive(Clone, Copy)]
struct Channel {
    program: u8,
    volume: u8,
    expression: u8,
    pan: u8,
    sustain: bool,
    /// -8192..8191: two semitones down or up.
    bend: i32,
}

const CHANNEL: Channel = Channel { program: 0, volume: 100, expression: 127, pan: 64, sustain: false, bend: 0 };

/// Where MIDI bytes come from.
#[derive(Clone, Copy)]
pub enum Port {
    Mpu,
    Dsp,
}

/// The running status and the data bytes of the message so far.
#[derive(Clone, Copy, Default)]
struct Stream {
    status: u8,
    data: [u8; 2],
    got: usize,
}

pub struct Synth {
    voices: [Voice; VOICES],
    channels: [Channel; 16],
    /// One parser for each way in (`Port`): their bytes may interleave.
    streams: [Stream; 2],
    noise: u32,
    age: u32,
    /// A note was struck since the start (the host stream must run).
    pub keyed: bool,
}

impl Default for Synth {
    fn default() -> Synth {
        Synth {
            voices: [Voice::default(); VOICES],
            channels: [CHANNEL; 16],
            streams: [Stream::default(); 2],
            noise: 1,
            age: 0,
            keyed: false,
        }
    }
}

/// The phase step of `note`, bent by `bend` (+-8192 is two semitones).
fn step_of(note: u8, bend: i32) -> u32 {
    let table = |n: i32| {
        let n = n.clamp(0, 131);
        TOP_OCTAVE[(n % 12) as usize] >> (10 - n / 12)
    };
    let fine = note as i32 * 4096 + bend;
    let (semitone, rest) = (fine.div_euclid(4096), fine.rem_euclid(4096) as u64);
    let low = table(semitone);
    (low + (table(semitone + 1).saturating_sub(low) * rest >> 12)) as u32
}

/// Waveform, decay while held and release of an instrument (the families of General MIDI are eight programs each).
fn instrument(program: u8) -> (Wave, u32, u32) {
    match program / 8 {
        0 | 1 => (Wave::Triangle, 3, 20), // piano, chromatic percussion
        2 => (Wave::Square, 0, 40),       // organ
        3 | 4 => (Wave::Saw, 3, 30),      // guitar, bass
        5..=7 => (Wave::Saw, 0, 15),      // strings, ensemble, brass
        8 | 9 => (Wave::Square, 0, 25),   // reed, pipe
        10 => (Wave::Square, 0, 30),      // synth lead
        11 => (Wave::Triangle, 0, 8),     // synth pad
        _ => (Wave::Triangle, 6, 30),     // effects, ethnic, percussive
    }
}

impl Synth {
    /// One byte of the MIDI stream of `port`.
    pub fn receive(&mut self, port: Port, byte: u8) {
        let s = &mut self.streams[port as usize];
        match byte {
            0xF8..=0xFF => {}            // real time messages come in between and change nothing
            0xF0..=0xF7 => s.status = 0, // system messages: their data is skipped
            0x80..=0xEF => {
                s.status = byte;
                s.got = 0;
            }
            _ if s.status == 0 => {}
            _ => {
                s.data[s.got] = byte;
                s.got += 1;
                if s.got == if matches!(s.status >> 4, 0xC | 0xD) { 1 } else { 2 } {
                    s.got = 0;
                    let Stream { status, data, .. } = *s;
                    self.message(status >> 4, status & 15, data[0], data[1]);
                }
            }
        }
    }

    /// A port starts over: a message that is half there is forgotten.
    pub fn restart(&mut self, port: Port) {
        self.streams[port as usize] = Stream::default();
    }

    fn message(&mut self, kind: u8, channel: u8, first: u8, second: u8) {
        let c = &mut self.channels[channel as usize];
        match kind {
            0x8 => self.note_off(channel, first),
            0x9 if second == 0 => self.note_off(channel, first),
            0x9 => self.note_on(channel, first, second),
            0xB => self.control(channel, first, second),
            0xC => c.program = first,
            0xE => {
                c.bend = ((second as i32) << 7 | first as i32) - 8192;
                let bend = c.bend;
                for v in self.voices.iter_mut().filter(|v| v.on && v.channel == channel && channel as usize != DRUMS) {
                    v.step = step_of(v.note, bend);
                }
            }
            _ => {} // key and channel pressure
        }
    }

    fn control(&mut self, channel: u8, number: u8, value: u8) {
        let c = &mut self.channels[channel as usize];
        match number {
            7 => c.volume = value,
            10 => c.pan = value,
            11 => c.expression = value,
            64 => {
                c.sustain = value >= 64;
                if !c.sustain {
                    self.release(channel, |v| !v.key_down);
                }
            }
            120 => self.voices.iter_mut().filter(|v| v.channel == channel).for_each(|v| v.on = false),
            121 => self.reset_controllers(channel),
            // all notes off: as if every key went up, so the pedal still holds them
            123 => {
                let sustain = c.sustain;
                for v in self.voices.iter_mut().filter(|v| v.on && v.channel == channel) {
                    v.key_down = false;
                    v.held &= sustain;
                }
            }
            _ => {}
        }
    }

    /// Expression full, pitch bend centred (sounding notes too) and the pedal up.
    fn reset_controllers(&mut self, channel: u8) {
        let c = &mut self.channels[channel as usize];
        (c.expression, c.bend, c.sustain) = (127, 0, false);
        self.release(channel, |v| !v.key_down);
        if channel as usize != DRUMS {
            for v in self.voices.iter_mut().filter(|v| v.on && v.channel == channel) {
                v.step = step_of(v.note, 0);
            }
        }
    }

    fn release(&mut self, channel: u8, which: impl Fn(&Voice) -> bool) {
        for v in self.voices.iter_mut().filter(|v| v.on && v.channel == channel && which(v)) {
            v.held = false;
        }
    }

    fn note_on(&mut self, channel: u8, note: u8, velocity: u8) {
        let c = self.channels[channel as usize];
        let (wave, decay, release) = if channel as usize == DRUMS {
            // bass drums and toms are tones, everything else is noise; cymbals ring longer
            let cymbal = matches!(note, 46 | 49 | 51 | 52 | 55 | 57 | 59);
            let tone = matches!(note, 35 | 36 | 41 | 43 | 45 | 47 | 48 | 50);
            (if tone { Wave::Triangle } else { Wave::Noise }, if cymbal { 5 } else { 20 }, 20)
        } else {
            instrument(c.program)
        };
        self.release(channel, |v| v.note == note);
        // a free voice, else the oldest
        let at = (0..VOICES)
            .find(|&i| !self.voices[i].on)
            .unwrap_or_else(|| (0..VOICES).min_by_key(|&i| self.voices[i].age).unwrap_or(0));
        self.age = self.age.wrapping_add(1);
        let step = step_of(note, if channel as usize == DRUMS { 0 } else { c.bend });
        self.voices[at] = Voice {
            on: true,
            held: true,
            key_down: true,
            channel,
            note,
            velocity,
            wave,
            phase: 0,
            step,
            level: FULL,
            decay,
            release,
            age: self.age,
        };
        self.keyed = true;
    }

    fn note_off(&mut self, channel: u8, note: u8) {
        let sustain = self.channels[channel as usize].sustain;
        for v in self.voices.iter_mut().filter(|v| v.on && v.channel == channel && v.note == note) {
            v.key_down = false;
            // a drum rings out by itself
            v.held = sustain || channel as usize == DRUMS;
        }
    }

    /// All notes end at once and the channels are as at the start.
    pub fn silence(&mut self) {
        self.voices.iter_mut().for_each(|v| v.on = false);
        self.channels = [CHANNEL; 16];
    }

    /// Adds the voices to the stereo `frames`, scaled by `gain` (per side, 1024 is full).
    pub fn render(&mut self, frames: &mut [i16], gain: [i32; 2]) {
        for v in self.voices.iter_mut().filter(|v| v.on) {
            let c = self.channels[v.channel as usize];
            // velocity, volume and expression are each 0..127
            let loud = v.velocity as i64 * c.volume as i64 * c.expression as i64 * AMPLITUDE / (127 * 127 * 127);
            let side = [(127 - c.pan as i64).min(64), (c.pan as i64).min(64)];
            let amount = [0, 1].map(|i| loud * side[i] * gain[i] as i64 / (64 * 1024));
            for frame in frames.chunks_exact_mut(2) {
                let before = v.phase;
                v.phase = v.phase.wrapping_add(v.step);
                let sample: i64 = match v.wave {
                    Wave::Square => {
                        if v.phase < 1 << 31 {
                            16384
                        } else {
                            -16384
                        }
                    }
                    Wave::Saw => (v.phase >> 17) as i64 - 16384,
                    Wave::Triangle => {
                        let p = (v.phase >> 15) as i64; // 0..131072
                        (if p < 65536 { p } else { 131_071 - p }) - 32768
                    }
                    Wave::Noise => {
                        if v.phase < before || v.phase & 0x0FFF_FFFF < v.step {
                            self.noise ^= self.noise << 13;
                            self.noise ^= self.noise >> 17;
                            self.noise ^= self.noise << 5;
                        }
                        (self.noise >> 17) as i64 - 16384
                    }
                };
                for (out, amount) in frame.iter_mut().zip(amount) {
                    let value = *out as i64 + ((sample * amount >> 15) * v.level as i64 >> 16);
                    *out = value.clamp(-32768, 32767) as i16;
                }
                let fall = if v.held { v.decay } else { v.release };
                if fall != 0 {
                    v.level -= ((v.level as u64 * fall as u64) >> 16).max(1).min(v.level as u64) as u32;
                    // below about -48 dB it is over
                    if v.level < FULL >> 8 {
                        v.on = false;
                        break;
                    }
                }
            }
        }
    }
}
