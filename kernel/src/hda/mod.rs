//! Sound: an Intel High Definition Audio controller and its codecs, playing and recording 16-bit stereo at 48 kHz.
//! Every sound is a channel of the kernel mixer (`channel`, `mixer`), which converts the rates, applies the volumes
//! and owns the device's output ring (`stream`). Played buffers raise an MSI message (`interrupt`), so the mixer
//! sleeps until then; without MSI it looks every tick. Each codec's widget graph is read generically (`codec`), the
//! paths from the DACs to the output pins and from the input pins to an ADC are searched and switched on (`paths`),
//! known codecs get their fixes (`quirks`), headphone jacks are watched (`jack`) and the microphone or line input
//! can be recorded (`capture`).

mod capture;
mod channel;
mod codec;
mod interrupt;
mod jack;
pub mod mixer;
mod paths;
mod quirks;
mod setup;
mod stream;
mod wav;

pub use capture::{MAX_SECONDS, RECORDING, Recorder, record, source as record_source};
pub use channel::{CLASS_NAMES, Class, Stream, list as channels};
pub use wav::{parse_wav, tone, wav_file};

use crate::dma::Dma;
use crate::sync::Mutex;
use crate::{cpu, pci, println, task};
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
    output_stream: usize, // register offset of the first output stream
    /// Register offset of the first input stream, if the controller has one.
    input_stream: Option<usize>,
    /// Every codec's graph, the output paths (graph index, path) and the input chosen for recording.
    graphs: Vec<codec::Graph>,
    outputs: Vec<(usize, paths::Path)>,
    input: Option<(usize, paths::Path)>,
    jacks: jack::Jacks,
    description: String,
    /// Commands in a row that got no answer: a codec that is dead is not asked (50 ms each) for every widget.
    silent: core::sync::atomic::AtomicU32,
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
        use core::sync::atomic::Ordering::Relaxed;
        if self.silent.load(Relaxed) >= 8 {
            return None;
        }
        let answer = self.command_once(word);
        if answer.is_some() {
            self.silent.store(0, Relaxed);
        } else {
            self.silent.fetch_add(1, Relaxed);
        }
        answer
    }

    fn command_once(&self, word: u32) -> Option<u32> {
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

    /// A verb with a 12-bit id and an 8-bit payload to the codec at `addr`.
    fn verb_at(&self, addr: u32, nid: u8, verb: u32, payload: u32) -> u32 {
        self.command((addr & 0xF) << 28 | (nid as u32) << 20 | verb << 8 | (payload & 0xFF)).unwrap_or(0)
    }

    /// A verb with a 4-bit id and a 16-bit payload.
    fn verb16_at(&self, addr: u32, nid: u8, verb: u32, payload: u32) {
        self.command((addr & 0xF) << 28 | (nid as u32) << 20 | verb << 16 | (payload & 0xFFFF));
    }

    fn parameter_at(&self, addr: u32, nid: u8, id: u32) -> u32 {
        self.verb_at(addr, nid, 0xF00, id)
    }

    /// Resets a stream descriptor (output or input) and leaves it stopped.
    fn reset_stream(&self, sd: usize) {
        self.w8(sd + SD_CTL, 0);
        let end = cpu::Deadline::after_ms(50);
        while self.r8(sd + SD_CTL) & 2 != 0 && !end.expired() {}
        self.w8(sd + SD_CTL, 1);
        let end = cpu::Deadline::after_ms(50);
        while self.r8(sd + SD_CTL) & 1 == 0 && !end.expired() {}
        self.w8(sd + SD_CTL, 0);
        let end = cpu::Deadline::after_ms(50);
        while self.r8(sd + SD_CTL) & 1 != 0 && !end.expired() {}
        self.w8(sd + SD_STS, 0x1C);
    }

    /// Tells every DAC of the output paths the stream format (48 kHz, 16 bit, stereo).
    fn set_output_format(&self) {
        for (g, path) in &self.outputs {
            self.verb16_at(self.graphs[*g].addr, path.converter(), 0x2, 0x0011);
        }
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
        let base = crate::phys::phys_to_virt(base as u64) as usize;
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

/// The first line: the card; then one line per codec and path.
pub fn status() -> Option<String> {
    HDA.lock().as_ref().map(|h| h.description.clone())
}

/// Checks of the mixer and the codec graph search, for `selftest`.
pub fn selftest() -> bool {
    mixer::selftest() && paths::selftest() && wav::selftest()
}

/// Waits until the mixer has taken something or a sound was queued, at most `ticks` timer ticks.
pub fn wait(ticks: u64) {
    mixer::wait(ticks);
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
