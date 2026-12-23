//! A mixer channel: one sound source (the DOS machine, a beep, a WAV file, a program) with its own sample rate,
//! volume and a short queue. The writer fills the queue with interleaved 16-bit stereo frames; the mixer thread takes
//! them out, converted to the device rate (linear interpolation, fixed point), and adds them to the others.
//! Each channel has its own short lock, so writers never wait for each other or for the hardware.

use super::mixer;
use crate::sync::Lock;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU16, AtomicU64, Ordering};

/// How many sources can play at the same time.
pub const CHANNELS: usize = 8;
/// The queue of a channel holds about this much sound (at its own rate).
const QUEUE_MS: usize = 100;

/// Who a channel belongs to; each class has its own volume (`volume dos 50`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Class {
    /// Beeps and `play`.
    System = 0,
    /// The DOS machine (speaker, AdLib, Sound Blaster).
    Dos = 1,
    /// Programs and tests.
    Program = 2,
}

pub const CLASS_NAMES: [&str; 3] = ["system", "dos", "programs"];

/// Q15 volume of each class (32767 = 100 %).
pub(super) static CLASS_VOLUME: [AtomicU16; 3] = [const { AtomicU16::new(32767) }; 3];

pub(super) struct Queue {
    /// Interleaved stereo frames; `read` and `write` count frames since the start (they do not wrap).
    pub data: Vec<i16>,
    pub read: u64,
    pub write: u64,
    /// Position between frame `read` and `read + 1`, in 1/2^32 of a frame.
    pub frac: u32,
    /// Source frames per device frame, in 1/2^32.
    pub step: u64,
}

impl Queue {
    fn frames(&self) -> usize {
        self.data.len() / 2
    }

    pub fn queued(&self) -> u64 {
        self.write - self.read
    }

    fn at(&self, frame: u64) -> (i32, i32) {
        let i = (frame % self.frames() as u64) as usize * 2;
        (self.data[i] as i32, self.data[i + 1] as i32)
    }

    /// Converts up to `out.len() / 2` device frames into `out` (scaled by `gain`, Q15) and adds them there; returns
    /// how many frames were made. A frame between two source frames needs both, so the last one waits for more.
    pub fn mix_into(&mut self, out: &mut [i32], gain: i32) -> usize {
        let mut made = 0;
        for frame in out.chunks_exact_mut(2) {
            let queued = self.queued();
            if queued == 0 || (self.frac != 0 && queued < 2) {
                break;
            }
            let (l0, r0) = self.at(self.read);
            let (l, r) = if self.frac == 0 {
                (l0, r0)
            } else {
                let (l1, r1) = self.at(self.read + 1);
                let t = (self.frac >> 17) as i32; // 15 bits
                (l0 + ((l1 - l0) * t >> 15), r0 + ((r1 - r0) * t >> 15))
            };
            frame[0] += l * gain >> 15;
            frame[1] += r * gain >> 15;
            made += 1;
            let next = self.frac as u64 + self.step;
            self.read += next >> 32;
            self.frac = next as u32;
        }
        made
    }
}

pub(super) struct Slot {
    pub used: AtomicBool,
    pub class: AtomicU8,
    /// Q15 volume of this channel alone.
    pub volume: AtomicU16,
    /// The device's byte count after the channel's last frame was written to it (for `drain`).
    pub done_at: AtomicU64,
    pub queue: Lock<Option<Queue>>,
    /// The mixer leaves what is queued where it is.
    pub paused: AtomicBool,
}

pub(super) static SLOTS: [Slot; CHANNELS] = [const {
    Slot {
        used: AtomicBool::new(false),
        class: AtomicU8::new(0),
        volume: AtomicU16::new(32767),
        done_at: AtomicU64::new(0),
        queue: Lock::new(None),
        paused: AtomicBool::new(false),
    }
}; CHANNELS];

/// An open channel; closed when dropped (what is still queued is dropped too: `drain` first to hear it).
pub struct Stream(usize);

impl Stream {
    /// Opens a channel for interleaved stereo frames at `rate` Hz (4 to 192 kHz).
    pub fn open(class: Class, rate: u32) -> Result<Stream, &'static str> {
        if !(4000..=192_000).contains(&rate) {
            return Err("unsupported sample rate");
        }
        if !super::present() {
            return Err("no sound card (QEMU: -device intel-hda -device hda-duplex)");
        }
        let index = SLOTS
            .iter()
            .position(|s| s.used.compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed).is_ok())
            .ok_or("too many sounds at once")?;
        let slot = &SLOTS[index];
        let frames = (rate as usize * QUEUE_MS / 1000).max(1024);
        let queue = Queue {
            data: alloc::vec![0; frames * 2],
            read: 0,
            write: 0,
            frac: 0,
            step: ((rate as u64) << 32) / mixer::RATE as u64,
        };
        slot.class.store(class as u8, Ordering::Relaxed);
        slot.volume.store(32767, Ordering::Relaxed);
        slot.done_at.store(0, Ordering::Relaxed);
        slot.paused.store(false, Ordering::Relaxed);
        *slot.queue.lock() = Some(queue);
        let stream = Stream(index); // closes the slot again if the mixer cannot start
        mixer::ensure_running()?;
        Ok(stream)
    }

    fn slot(&self) -> &'static Slot {
        &SLOTS[self.0]
    }

    /// How many frames `push` would take now.
    pub fn room(&self) -> usize {
        self.slot().queue.lock().as_ref().map_or(0, |q| q.frames() - q.queued() as usize)
    }

    /// Queues interleaved stereo frames without waiting; returns how many frames were taken.
    pub fn push(&self, samples: &[i16]) -> usize {
        let was_empty;
        let taken = {
            let mut guard = self.slot().queue.lock();
            let Some(q) = guard.as_mut() else { return 0 };
            was_empty = q.queued() == 0;
            let frames = (samples.len() / 2).min(q.frames() - q.queued() as usize);
            let size = q.frames() as u64;
            for (i, pair) in samples[..frames * 2].chunks_exact(2).enumerate() {
                let at = ((q.write + i as u64) % size) as usize * 2;
                q.data[at] = pair[0];
                q.data[at + 1] = pair[1];
            }
            q.write += frames as u64;
            frames
        };
        if was_empty && taken > 0 {
            mixer::kick();
        }
        taken
    }

    /// How many pushed frames the mixer has not taken yet.
    pub fn queued(&self) -> u64 {
        self.slot().queue.lock().as_ref().map_or(0, Queue::queued)
    }

    /// Drops what is queued and not yet mixed.
    pub fn flush(&self) {
        if let Some(q) = self.slot().queue.lock().as_mut() {
            (q.read, q.frac) = (q.write, 0);
        }
    }

    pub fn set_paused(&self, on: bool) {
        self.slot().paused.store(on, Ordering::Release);
        if !on {
            mixer::kick();
        }
    }

    /// Waits until the mixer has taken something (about one device buffer, 21 ms), at most `ticks` timer ticks.
    pub fn wait(&self, ticks: u64) {
        mixer::wait(ticks);
    }

    /// Pushes all of `samples`, waiting as needed (at most the time they take plus a second).
    pub fn push_all(&self, samples: &[i16], rate: u32) {
        let ms = (samples.len() / 2) as u64 * 1000 / rate.max(1) as u64;
        let end = crate::cpu::Deadline::after_ms(ms + 1000);
        let mut at = 0;
        while at + 1 < samples.len() && !end.expired() {
            at += self.push(&samples[at..]) * 2;
            if at + 1 < samples.len() {
                self.wait(2);
            }
        }
    }

    /// Waits until everything queued has been played by the device (at most half a second past the queue).
    pub fn drain(&self) {
        let end = crate::cpu::Deadline::after_ms(QUEUE_MS as u64 + 500);
        while !end.expired() {
            let queued = self.slot().queue.lock().as_ref().map_or(0, |q| q.queued());
            if queued < 2 && mixer::played() >= self.slot().done_at.load(Ordering::Acquire) {
                return;
            }
            self.wait(1);
        }
    }

    /// This channel's own volume in percent (the class and master volumes apply as well).
    pub fn set_volume(&self, percent: u32) {
        self.slot().volume.store(mixer::q15(percent), Ordering::Relaxed);
    }

    fn close(&self) {
        let slot = self.slot();
        *slot.queue.lock() = None;
        slot.used.store(false, Ordering::Release);
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.close();
    }
}

/// The open channels: (slot, class, queued milliseconds).
pub fn list() -> Vec<(usize, Class, u32)> {
    let mut out = Vec::new();
    for (i, slot) in SLOTS.iter().enumerate() {
        if !slot.used.load(Ordering::Acquire) {
            continue;
        }
        let class = match slot.class.load(Ordering::Relaxed) {
            1 => Class::Dos,
            2 => Class::Program,
            _ => Class::System,
        };
        let ms = slot.queue.lock().as_ref().map_or(0, |q| (q.queued() * 1000 * (1 << 32) / q.step.max(1)) as u32)
            / mixer::RATE;
        out.push((i, class, ms));
    }
    out
}
