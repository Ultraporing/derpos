//! Sound: an Intel High Definition Audio controller and its codec, playing 16-bit
//! stereo at 48 kHz. Every sound is a channel of the kernel mixer (`channel`, `mixer`), which converts the rates,
//! applies the volumes and owns the device's output ring (`stream`). Played buffers raise an MSI message
//! (`interrupt`), so the mixer sleeps until then; without MSI it looks every tick. The codec's
//! widgets are walked to find an output pin and the converter behind it; every
//! output pin that is connected gets switched on.

mod channel;
mod interrupt;
mod jack;
pub mod mixer;
mod stream;
mod wav;

pub use channel::{CLASS_NAMES, Class, Stream, list as channels};
pub use wav::{parse_wav, tone};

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
                let index = (hda.output_stream - 0x80) / 0x20;
                interrupt::enable(f, base, hda.output_stream, index);
                *HDA.lock() = Some(hda);
                return;
            }
            None => println!("sound: the audio controller has no usable output"),
        }
    }
}

pub fn status() -> Option<String> {
    HDA.lock().as_ref().map(|h| h.description.clone())
}

/// Checks of the mixer and the codec graph search, for `selftest`.
pub fn selftest() -> bool {
    mixer::selftest()
}

/// Is there a sound card with an output?
pub fn present() -> bool {
    HDA.lock().is_some()
}

/// Plays interleaved 16-bit stereo samples at `rate` through a channel of the mixer and returns when they have been
/// played (other sounds keep playing meanwhile).
pub fn play(samples: &[i16], rate: u32) -> Result<(), &'static str> {
    let stream = Stream::open(Class::System, rate)?;
    stream.push_all(samples, rate);
    stream.drain();
    Ok(())
}
