//! What DerpOS's `dsound.dll` (userland/windows/dsound) asks of the kernel: one channel of the mixer for the program,
//! at the mixer's own rate. The DLL mixes its buffers itself; only that result comes here.

use super::*;
use crate::hda::{self, Class, Stream};

/// The mixer's rate, which `dsound.dll` mixes at.
const RATE: u32 = 48000;
/// The most frames taken in one call.
const FRAMES: u64 = 4096;

impl Process {
    /// `DerpAudioOpen()`: 1 if the program has its channel now.
    fn audio_open(&mut self) -> u64 {
        if self.winx.audio.is_none() && hda::present() {
            self.winx.audio = Stream::open(Class::Program, RATE).ok();
        }
        self.winx.audio.is_some() as u64
    }

    /// `DerpAudioWrite(samples, frames)`: queues 16 bit stereo frames; how many were taken.
    fn audio_write(&mut self, samples: u64, frames: u64) -> u64 {
        let bytes = (frames & 0xFFFF_FFFF).min(FRAMES) * 4;
        if self.winx.audio.is_none() || !self.accessible(samples, bytes, false) {
            return 0;
        }
        let data = usercopy::vec::<u8>(samples, bytes as usize);
        let samples: Vec<i16> = data.chunks_exact(2).map(|s| i16::from_le_bytes([s[0], s[1]])).collect();
        self.winx.audio.as_ref().map_or(0, |stream| stream.push(&samples) as u64)
    }
}

pub(super) fn call(p: &mut Process, _rsp: u64, name: &str, a: [u64; 4]) -> Done {
    Done::Return(match name {
        "DerpAudioOpen" => p.audio_open(),
        "DerpAudioWrite" => p.audio_write(a[0], a[1]),
        "DerpAudioQueued" => p.winx.audio.as_ref().map_or(0, Stream::queued),
        "DerpAudioClose" => {
            p.winx.audio = None;
            0
        }
        _ => return Done::Next,
    })
}
