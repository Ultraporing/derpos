//! Recording: the ADC of the chosen input path (microphone first, else line in) sends on stream tag 2 into the
//! controller's first input stream, a ring of 16 buffers of 4 KiB (about 340 ms). The recorder copies what has
//! arrived every timer tick. The position register is the device's word: it is taken modulo the ring and
//! counted forward only, so a wrong value can at worst repeat or skip a part of the ring, never read outside it.
//!
//! Privacy: only one recording at a time, `RECORDING` is set for its whole length (the taskbar shows it, the
//! shell prints a line when it starts and ends), and the shell asks for the Audio right first.

use super::setup::IN_TAG;
use super::*;
use core::sync::atomic::{AtomicBool, Ordering};

const ENTRIES: usize = 16;
const CHUNK: usize = 4 << 10;
/// At most this long (bounds the memory: 11 MiB).
pub const MAX_SECONDS: u32 = 60;

/// True while something is being recorded: the visible indicator reads it.
pub static RECORDING: AtomicBool = AtomicBool::new(false);

struct Capture {
    data: Dma,
    _list: Dma,
    bytes: usize,
    last: usize,
}

/// Clears the indicator however the recording ends.
struct Indicator;

impl Drop for Indicator {
    fn drop(&mut self) {
        RECORDING.store(false, Ordering::Release);
    }
}

impl Hda {
    fn capture_start(&self) -> Result<Capture, &'static str> {
        let sd = self.input_stream.ok_or("the sound card has no input stream")?;
        let (g, path) = self.input.as_ref().ok_or("no microphone or line input found")?;
        let bytes = ENTRIES * CHUNK;
        let mut data = Dma::new(bytes).ok_or("out of memory")?;
        data.bytes().fill(0);
        let mut list = Dma::aligned(ENTRIES * 16, 128).ok_or("out of memory")?;
        for i in 0..ENTRIES {
            let address = data.phys() + (i * CHUNK) as u64;
            list.write32(i * 16, address as u32);
            list.write32(i * 16 + 4, (address >> 32) as u32);
            list.write32(i * 16 + 8, CHUNK as u32);
            list.write32(i * 16 + 12, 0);
        }
        self.reset_stream(sd);
        self.w8(sd + SD_CTL + 2, (IN_TAG << 4) as u8);
        self.w32(sd + SD_CBL, bytes as u32);
        self.w16(sd + SD_LVI, (ENTRIES - 1) as u16);
        self.w16(sd + SD_FMT, 0x0011); // 48 kHz, 16 bit, two channels
        self.w32(sd + SD_BDLPL, list.phys() as u32);
        self.w32(sd + SD_BDLPU, (list.phys() >> 32) as u32);
        self.verb16_at(self.graphs[*g].addr, path.converter(), 0x2, 0x0011);
        self.w8(sd + SD_CTL, 2); // run
        Ok(Capture { data, _list: list, bytes, last: 0 })
    }

    /// Copies what arrived since the last look into `out`; returns the number of bytes.
    fn capture_take(&self, capture: &mut Capture, out: &mut Vec<i16>, limit: usize) -> usize {
        let Some(sd) = self.input_stream else { return 0 };
        let position = (self.r32(sd + SD_LPIB) as usize % capture.bytes) & !3;
        let mut new = (position + capture.bytes - capture.last) % capture.bytes;
        new = new.min(limit.saturating_sub(out.len()) * 2);
        let mut at = capture.last;
        let bytes = capture.data.bytes();
        for _ in 0..new / 2 {
            out.push(i16::from_le_bytes([bytes[at], bytes[at + 1]]));
            at = (at + 2) % capture.bytes;
        }
        capture.last = at;
        new
    }

    fn capture_stop(&self, capture: Capture) {
        if let Some(sd) = self.input_stream {
            self.reset_stream(sd); // stopped and reset: nothing more is written into the memory
        }
        drop(capture);
    }
}

/// A running recording that the caller takes from as it goes (the DOS machine's Sound Blaster); ends when dropped.
pub struct Recorder {
    capture: Option<Capture>,
    _indicator: Indicator,
}

impl Recorder {
    pub fn start() -> Result<Recorder, &'static str> {
        if RECORDING.swap(true, Ordering::AcqRel) {
            return Err("another recording is running");
        }
        let indicator = Indicator;
        let capture = HDA.lock().as_ref().ok_or("no sound card")?.capture_start()?;
        Ok(Recorder { capture: Some(capture), _indicator: indicator })
    }

    /// Appends what arrived (48 kHz interleaved stereo) to `out`, up to `limit` samples in all.
    pub fn take(&mut self, out: &mut Vec<i16>, limit: usize) -> usize {
        let Some(capture) = self.capture.as_mut() else { return 0 };
        HDA.lock().as_ref().map_or(0, |h| h.capture_take(capture, out, limit))
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        let Some(capture) = self.capture.take() else { return };
        match HDA.lock().as_ref() {
            Some(h) => h.capture_stop(capture),
            // the device could not be stopped: its memory must never be reused
            None => core::mem::forget(capture),
        }
    }
}

/// Records `seconds` of 48 kHz 16-bit stereo from the input path; returns the interleaved samples.
pub fn record(seconds: u32) -> Result<Vec<i16>, &'static str> {
    let seconds = seconds.clamp(1, MAX_SECONDS);
    let mut recorder = Recorder::start()?;
    let want = 48_000 * 2 * seconds as usize;
    let mut out = Vec::with_capacity(want);
    let end = cpu::Deadline::after_ms(seconds as u64 * 1000 + 2000);
    let silent = cpu::Deadline::after_ms(1000);
    let mut result = Ok(());
    while out.len() < want {
        let got = recorder.take(&mut out, want);
        if end.expired() || (out.is_empty() && got == 0 && silent.expired()) {
            result = Err("the input delivers no data");
            break;
        }
        if crate::script::interrupted() {
            break;
        }
        task::sleep(1);
    }
    drop(recorder);
    result.map(|()| out)
}

/// The input that would be recorded: "mic (codec 0, pin 5)".
pub fn source() -> Option<String> {
    let guard = HDA.lock();
    let h = guard.as_ref()?;
    h.input_stream?;
    let (g, path) = h.input.as_ref()?;
    Some(alloc::format!("{} (codec {}, pin {})", codec::device_name(path.device), h.graphs[*g].addr, path.pin()))
}
