//! The mixer thread and what it computes with: positions in 16.16 frames, gains in 16.16. All playing buffers are
//! added up in chunks of 10 ms and kept about 50 ms ahead of the kernel's mixer.

use crate::buffer::{self, Buffer};
use crate::sys;
use core::sync::atomic::{AtomicU32, Ordering};

pub const RATE: u32 = 48000;
const CHUNK: usize = 480;
/// Frames kept queued in the kernel.
const AHEAD: u32 = 2400;
/// Gain 1.
pub const FULL: u32 = 1 << 16;

/// Frames handed to the kernel so far (wraps after a day; only differences count).
pub static WRITTEN: AtomicU32 = AtomicU32::new(0);
static STARTED: AtomicU32 = AtomicU32::new(0);
/// A chunk being mixed: too big for the stack (no `__chkstk` here). Used under the lock only.
static mut SUM: [i32; CHUNK * 2] = [0; CHUNK * 2];
static mut OUT: [i16; CHUNK * 2] = [0; CHUNK * 2];
/// The primary buffer's volume.
pub static MASTER: AtomicU32 = AtomicU32::new(FULL);

/// 2^(-i/16) in 16.16.
const FRACTIONS: [u32; 16] =
    [65536, 62757, 60097, 57549, 55109, 52772, 50535, 48393, 46341, 44376, 42495, 40693, 38968, 37316, 35734, 34219];

/// The gain of an attenuation in hundredths of a decibel: 602 of them halve the amplitude.
pub fn gain(attenuation: u32) -> u32 {
    let octaves = attenuation.min(10_000) * 4096 / 602; // in 1/4096
    FRACTIONS[(octaves >> 8 & 15) as usize] >> (octaves >> 12)
}

/// Source frames per output frame in 16.16, for a source of `rate` Hz (at most 200000).
pub fn step(rate: u32) -> u32 {
    (rate / RATE) << 16 | ((rate % RATE) << 16) / RATE
}

/// Frames that are queued in the kernel; the one it keeps to change the rate does not count.
pub fn queued() -> u32 {
    // SAFETY: plain call
    let queued = unsafe { sys::DerpAudioQueued() };
    if queued < 2 { 0 } else { queued }
}

/// Starts the mixer thread once; called with the lock held.
pub fn start() -> bool {
    if STARTED.load(Ordering::Relaxed) != 0 {
        return true;
    }
    let mut id = 0;
    // SAFETY: `run` never returns and uses only statics
    let thread = unsafe { sys::CreateThread(0, 0, run, 0, 0, &mut id) };
    if thread == 0 {
        return false;
    }
    // SAFETY: the handle just made
    unsafe { sys::CloseHandle(thread) };
    STARTED.store(1, Ordering::Relaxed);
    true
}

unsafe extern "system" fn run(_: usize) -> u32 {
    loop {
        // the lock is free between two chunks, so that the program's calls do not wait for a whole refill
        loop {
            let _guard = sys::lock();
            if !(buffer::any_playing() && queued() < AHEAD && chunk()) {
                break;
            }
        }
        // SAFETY: plain call
        unsafe { sys::Sleep(5) };
    }
}

/// Mixes and queues one chunk; false if the kernel did not take it whole.
fn chunk() -> bool {
    // SAFETY: the caller holds the lock, and only this function uses the two
    let (sum, out) = unsafe { (&mut *(&raw mut SUM), &mut *(&raw mut OUT)) };
    sum.iter_mut().for_each(|s| *s = 0);
    let written = WRITTEN.load(Ordering::Relaxed);
    buffer::each_playing(|b| add(b, sum, written));
    let master = MASTER.load(Ordering::Relaxed) as i64;
    for (out, sum) in out.iter_mut().zip(sum.iter()) {
        *out = ((*sum as i64 * master) >> 16).clamp(i16::MIN as i64, i16::MAX as i64) as i16;
    }
    // SAFETY: that many frames
    let taken = unsafe { sys::DerpAudioWrite(out.as_ptr(), CHUNK as u32) };
    WRITTEN.store(written.wrapping_add(taken), Ordering::Relaxed);
    taken == CHUNK as u32
}

/// Adds the next frames of one buffer to `sum`; `written` is the count of frames before this chunk.
fn add(b: &mut Buffer, sum: &mut [i32; CHUNK * 2], written: u32) {
    let frames = b.frames();
    if frames == 0 || b.ended {
        return;
    }
    let step = step(b.frequency);
    let (left, right) = b.gains();
    for (i, out) in sum.chunks_exact_mut(2).enumerate() {
        if b.position >= frames {
            if !b.looping {
                (b.ended, b.end_at, b.position) = (true, written.wrapping_add(i as u32), frames);
                return;
            }
            b.position %= frames;
        }
        let next = match b.position + 1 {
            n if n < frames => n,
            _ if b.looping => 0,
            _ => b.position,
        };
        let (now, after) = (b.frame(b.position), b.frame(next));
        let between = |a: i32, z: i32| a + (((z - a) * (b.fraction >> 1) as i32) >> 15);
        out[0] = out[0].saturating_add((between(now.0, after.0) * left as i32) >> 16);
        out[1] = out[1].saturating_add((between(now.1, after.1) * right as i32) >> 16);
        let at = b.fraction + step;
        b.position += at >> 16;
        b.fraction = at & 0xFFFF;
    }
}
