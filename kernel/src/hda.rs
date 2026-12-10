//! Sound: an Intel High Definition Audio controller and its codec, playing 16-bit
//! stereo at 48 kHz (other rates are converted). Polled, no interrupts. The codec's
//! widgets are walked to find an output pin and the converter behind it; every
//! output pin that is connected gets switched on.

use crate::dma::Dma;
use crate::sync::Mutex;
use crate::{cpu, pci, println, task};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

// controller registers
const GCAP: usize = 0x00;
const GCTL: usize = 0x08;
const STATESTS: usize = 0x0E;
const ICOI: usize = 0x60;
const IRII: usize = 0x64;
const ICIS: usize = 0x68;
// stream descriptor registers (from the stream's base)
const SD_CTL: usize = 0x00;
const SD_STS: usize = 0x03;
const SD_LPIB: usize = 0x04;
const SD_CBL: usize = 0x08;
const SD_LVI: usize = 0x0C;
const SD_FMT: usize = 0x12;
const SD_BDLPL: usize = 0x18;
const SD_BDLPU: usize = 0x1C;

const MAX_BYTES: usize = 8 << 20;
const CHUNK: usize = 64 << 10;

/// A running stream over a ring buffer that the caller keeps filling (`stream_push`).
struct Ring {
    data: Dma,
    bytes: usize,
    /// Total bytes the stream has played (the position register wraps, this does not), and the last position seen.
    played: u64,
    last: usize,
    /// Total bytes written, and the total up to which the played part has been cleared to silence.
    written: u64,
    cleared: u64,
    _list: Dma,
}

struct Hda {
    ring: Option<Ring>,
    base: usize,
    codec: u32,
    output_stream: usize, // register offset of the first output stream
    dac: u8,
    description: String,
}

static HDA: Mutex<Option<Hda>> = Mutex::new(None);

impl Hda {
    fn r32(&self, at: usize) -> u32 {
        unsafe { ((self.base + at) as *const u32).read_volatile() }
    }
    fn w32(&self, at: usize, value: u32) {
        unsafe { ((self.base + at) as *mut u32).write_volatile(value) }
    }
    fn r16(&self, at: usize) -> u16 {
        unsafe { ((self.base + at) as *const u16).read_volatile() }
    }
    fn w16(&self, at: usize, value: u16) {
        unsafe { ((self.base + at) as *mut u16).write_volatile(value) }
    }
    fn r8(&self, at: usize) -> u8 {
        unsafe { ((self.base + at) as *const u8).read_volatile() }
    }
    fn w8(&self, at: usize, value: u8) {
        unsafe { ((self.base + at) as *mut u8).write_volatile(value) }
    }

    /// Sends a command through the immediate command interface.
    fn command(&self, word: u32) -> Option<u32> {
        let end = cpu::Deadline::after_ms(50);
        while self.r16(ICIS) & 1 != 0 {
            if end.expired() {
                return None;
            }
        }
        self.w16(ICIS, 2); // clear "response valid"
        self.w32(ICOI, word);
        self.w16(ICIS, self.r16(ICIS) | 1);
        while self.r16(ICIS) & 3 != 2 {
            if end.expired() {
                return None;
            }
        }
        Some(self.r32(IRII))
    }

    /// A verb with a 12-bit id and an 8-bit payload.
    fn verb(&self, nid: u8, verb: u32, payload: u32) -> u32 {
        self.command(self.codec << 28 | (nid as u32) << 20 | verb << 8 | (payload & 0xFF)).unwrap_or(0)
    }

    /// A verb with a 4-bit id and a 16-bit payload.
    fn verb16(&self, nid: u8, verb: u32, payload: u32) {
        self.command(self.codec << 28 | (nid as u32) << 20 | verb << 16 | (payload & 0xFFFF));
    }

    fn parameter(&self, nid: u8, id: u32) -> u32 {
        self.verb(nid, 0xF00, id)
    }

    /// Unmutes the amplifiers of a node at 0 dB.
    fn unmute(&self, nid: u8, caps: u32, function: u8) {
        if caps & 4 != 0 {
            let amp = match self.parameter(nid, 0x12) {
                0 => self.parameter(function, 0x12),
                a => a,
            };
            self.verb16(nid, 0x3, 0xB000 | (amp & 0x7F)); // output, left and right, gain
        }
        if caps & 2 != 0 {
            let amp = match self.parameter(nid, 0x0D) {
                0 => self.parameter(function, 0x0D),
                a => a,
            };
            for index in 0..8 {
                self.verb16(nid, 0x3, 0x7000 | index << 8 | (amp & 0x7F)); // input, left and right
            }
        }
    }

    /// The first entry of a node's connection list.
    fn source(&self, nid: u8) -> Option<u8> {
        let list = self.parameter(nid, 0x0E);
        if list & 0x7F == 0 {
            return None;
        }
        let entries = self.verb(nid, 0xF02, 0);
        Some(if list & 0x80 != 0 { entries as u16 as u8 } else { entries as u8 })
    }

    fn start(base: usize) -> Option<Hda> {
        let mut hda = Hda { ring: None, base, codec: 0, output_stream: 0, dac: 0, description: String::new() };
        let wait = |hda: &Hda, set: bool| {
            let end = cpu::Deadline::after_ms(100);
            while (hda.r32(GCTL) & 1 != 0) != set {
                if end.expired() {
                    return false;
                }
            }
            true
        };
        hda.w32(GCTL, 0);
        if !wait(&hda, false) {
            return None;
        }
        hda.w32(GCTL, 1);
        if !wait(&hda, true) {
            return None;
        }
        // the codecs announce themselves some time after the reset
        let end = cpu::Deadline::after_ms(200);
        while hda.r16(STATESTS) & 0x7FFF == 0 && !end.expired() {}
        let present = hda.r16(STATESTS) & 0x7FFF;
        if present == 0 {
            return None;
        }
        hda.codec = present.trailing_zeros();
        let inputs = (hda.r16(GCAP) >> 8 & 0xF) as usize;
        let outputs = (hda.r16(GCAP) >> 12 & 0xF) as usize;
        if outputs == 0 {
            return None;
        }
        hda.output_stream = 0x80 + 0x20 * inputs;

        // the audio function group
        let root = hda.parameter(0, 4);
        let (first, count) = ((root >> 16 & 0xFF) as u8, (root & 0xFF) as u8);
        let function = (first..first.saturating_add(count)).find(|&n| hda.parameter(n, 5) & 0xFF == 1)?;
        hda.verb(function, 0x705, 0); // power on
        let widgets = hda.parameter(function, 4);
        let (first, count) = ((widgets >> 16 & 0xFF) as u8, (widgets & 0xFF) as u8);
        let nodes: Vec<(u8, u32)> = (first..first.saturating_add(count)).map(|n| (n, hda.parameter(n, 9))).collect();
        let kind = |n: u8| nodes.iter().find(|w| w.0 == n).map_or(0xFF, |w| (w.1 >> 20 & 0xF) as u8);
        let caps_of = |n: u8| nodes.iter().find(|w| w.0 == n).map_or(0, |w| w.1);

        let mut converters: Vec<u8> = Vec::new();
        let mut pins = 0;
        for &(pin, caps) in nodes.iter().filter(|w| w.1 >> 20 & 0xF == 4) {
            if hda.parameter(pin, 0x0C) & 0x10 == 0 {
                continue; // cannot output
            }
            let config = hda.verb(pin, 0xF1C, 0);
            if config >> 30 == 1 {
                continue; // nothing connected
            }
            // follow the first connections to the converter
            let mut path = alloc::vec![pin];
            let mut node = pin;
            while kind(node) != 0 && path.len() < 6 {
                match hda.source(node) {
                    Some(next) if kind(next) != 0xFF => {
                        node = next;
                        path.push(node);
                    }
                    _ => break,
                }
            }
            if kind(node) != 0 {
                continue;
            }
            for &n in &path {
                hda.verb(n, 0x705, 0);
                hda.unmute(n, caps_of(n), function);
            }
            let headphone = config >> 20 & 0xF == 2;
            hda.verb(pin, 0x707, if headphone { 0xC0 } else { 0x40 });
            if hda.parameter(pin, 0x0C) & 0x10000 != 0 {
                hda.verb(pin, 0x70C, 2); // external amplifier on
            }
            let _ = caps;
            if !converters.contains(&node) {
                converters.push(node);
            }
            pins += 1;
        }
        // one converter drives the stream; with several, they all listen to it
        let dac = *converters.first()?;
        hda.dac = dac;
        for &c in &converters {
            hda.verb(c, 0x706, 1 << 4); // stream tag 1, channel 0
        }
        hda.description = format!("HDA codec {} with {pins} output(s)", hda.codec);
        // all converters must listen: the others are remembered by their stream tag setting above
        Some(hda)
    }

    /// Plays 16-bit stereo samples (interleaved) at 48 kHz.
    fn play(&self, samples: &[i16]) -> Result<(), &'static str> {
        let mut bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        // a little silence behind the sound, so that nothing is cut off
        bytes.extend(core::iter::repeat(0u8).take(48 * 4 * 20));
        let total = bytes.len().div_ceil(128) * 128;
        if total > MAX_BYTES {
            return Err("sound too long");
        }
        bytes.resize(total, 0);
        let mut data = Dma::new(total).ok_or("out of memory")?;
        data.bytes().copy_from_slice(&bytes);
        let entries = total.div_ceil(CHUNK);
        let mut list = Dma::aligned(entries * 16, 128).ok_or("out of memory")?;
        for i in 0..entries {
            let length = CHUNK.min(total - i * CHUNK);
            let at = i * 16;
            list.write32(at, (data.addr() + (i * CHUNK) as u64) as u32);
            list.write32(at + 4, ((data.addr() + (i * CHUNK) as u64) >> 32) as u32);
            list.write32(at + 8, length as u32);
            list.write32(at + 12, (i == entries - 1) as u32); // interrupt on completion of the last
        }
        let sd = self.output_stream;
        // reset the stream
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
        self.w8(sd + SD_CTL + 2, 1 << 4); // stream tag 1
        self.w32(sd + SD_CBL, total as u32);
        self.w16(sd + SD_LVI, (entries - 1) as u16);
        self.w16(sd + SD_FMT, 0x0011); // 48 kHz, 16 bit, two channels
        self.w32(sd + SD_BDLPL, list.addr() as u32);
        self.w32(sd + SD_BDLPU, (list.addr() >> 32) as u32);
        self.verb16(self.dac, 0x2, 0x0011);
        self.w8(sd + SD_CTL, 2); // run
        let milliseconds = (total as u64) / (48 * 4) + 500;
        let end = cpu::Deadline::after_ms(milliseconds);
        let mut done = false;
        while !end.expired() {
            if self.r8(sd + SD_STS) & 4 != 0 {
                done = true;
                break;
            }
            task::sleep(1);
        }
        self.w8(sd + SD_CTL, 0);
        self.w8(sd + SD_STS, 0x1C);
        if done { Ok(()) } else { Err("the sound did not finish (no output?)") }
    }
}

pub fn init() {
    let mut found = Vec::new();
    pci::for_each(|f| {
        if f.class() == 0x04_03_00 {
            found.push(f);
        }
    });
    for f in found {
        let base = (f.read(0x10) & !0xF) as usize;
        if base == 0 {
            continue;
        }
        f.write(4, f.read(4) & 0xFFFF | 6); // memory space and bus master
        match Hda::start(base) {
            Some(hda) => {
                *HDA.lock() = Some(hda);
                return;
            }
            None => println!("sound: the audio controller has no usable output"),
        }
    }
}

const RING_ENTRIES: usize = 4;
const RING_CHUNK: usize = 16 << 10;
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
            list.write32(i * 16 + 12, 0);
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
        self.w8(sd + SD_CTL, 2);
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
        task::sleep(1);
    }
}

pub fn stream_stop() {
    if let Some(h) = HDA.lock().as_mut() {
        h.stream_stop();
    }
}

pub fn status() -> Option<String> {
    HDA.lock().as_ref().map(|h| h.description.clone())
}

/// Plays interleaved 16-bit stereo samples at `rate` (converted to 48 kHz if different).
pub fn play(samples: &[i16], rate: u32) -> Result<(), &'static str> {
    let guard = HDA.lock();
    let hda = guard.as_ref().ok_or("no sound card (QEMU: -device intel-hda -device hda-duplex)")?;
    if rate == 48000 {
        return hda.play(samples);
    }
    if rate < 4000 || rate > 192_000 {
        return Err("unsupported sample rate");
    }
    // nearest neighbour: crude, but good enough for speech and effects
    let frames = samples.len() / 2;
    let out_frames = (frames as u64 * 48000 / rate as u64) as usize;
    let mut converted = Vec::with_capacity(out_frames * 2);
    for i in 0..out_frames {
        let from = ((i as u64 * rate as u64 / 48000) as usize).min(frames.saturating_sub(1));
        converted.push(samples[from * 2]);
        converted.push(samples[from * 2 + 1]);
    }
    hda.play(&converted)
}

/// A sine wave: integer arithmetic only.
pub fn tone(hz: u32, ms: u32, amplitude: i32) -> Vec<i16> {
    let frames = 48 * ms as usize;
    let mut out = Vec::with_capacity(frames * 2);
    for i in 0..frames {
        // phase in 1/65536 of a cycle
        let phase = ((i as u64 * hz as u64 * 65536 / 48000) & 0xFFFF) as i64;
        // a half wave is a parabola: 4 t (1 - t); close enough to a sine for a beep
        let t = phase & 0x7FFF;
        let half = (t * (32768 - t)) >> 13; // 0..32768
        let value = if phase < 32768 { half } else { -half };
        let sample = (value * amplitude as i64 / 32768) as i16;
        out.push(sample);
        out.push(sample);
    }
    out
}

/// Reads a WAV file (PCM, 8 or 16 bit, mono or stereo) and returns interleaved stereo samples and the rate.
pub fn parse_wav(data: &[u8]) -> Result<(Vec<i16>, u32), &'static str> {
    if data.len() < 12 || &data[..4] != b"RIFF" || &data[8..12] != b"WAVE" {
        return Err("not a WAV file");
    }
    let (mut at, mut format, mut samples) = (12, None, None);
    while at + 8 <= data.len() {
        let size = u32::from_le_bytes(data[at + 4..at + 8].try_into().unwrap()) as usize;
        let body = data.get(at + 8..(at + 8).saturating_add(size).min(data.len())).ok_or("damaged WAV file")?;
        match &data[at..at + 4] {
            b"fmt " if body.len() >= 16 => {
                format = Some((
                    u16::from_le_bytes([body[0], body[1]]),
                    u16::from_le_bytes([body[2], body[3]]),
                    u32::from_le_bytes(body[4..8].try_into().unwrap()),
                    u16::from_le_bytes([body[14], body[15]]),
                ))
            }
            b"data" => samples = Some(body),
            _ => {}
        }
        at += 8 + size + (size & 1);
    }
    let ((tag, channels, rate, bits), body) = format.zip(samples).ok_or("damaged WAV file")?;
    if tag != 1 || !(1..=2).contains(&channels) || !(bits == 8 || bits == 16) {
        return Err("only PCM WAV files with 8 or 16 bits and one or two channels are supported");
    }
    let step = bits as usize / 8;
    let values: Vec<i16> = body
        .chunks_exact(step)
        .map(|c| if bits == 16 { i16::from_le_bytes([c[0], c[1]]) } else { ((c[0] as i16) - 128) << 8 })
        .collect();
    let mut out = Vec::with_capacity(values.len() * 2);
    if channels == 1 {
        values.iter().for_each(|&v| out.extend_from_slice(&[v, v]));
    } else {
        out.extend_from_slice(&values[..values.len() / 2 * 2]);
    }
    Ok((out, rate))
}
