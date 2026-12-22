//! The kernel mixer: one thread owns the device's output ring and fills it from all open channels (`channel.rs`).
//! Each channel is converted to the device rate, scaled by its own and its class's volume and added up in 32 bits;
//! the master volume is applied to the sum, which is then saturated to 16 bits (no wrap-around crackle).
//!
//! The thread starts with the first channel and wakes when the device has played a buffer (the completion
//! interrupt) or when a channel that was empty gets new frames. It locks the device only to copy the mixed
//! frames into the ring, never while it waits. With no channel left for a while it stops the device and ends.

use super::channel::{CLASS_VOLUME, SLOTS};
use super::{HDA, interrupt, jack};
use crate::{irq, task};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, Ordering};

/// The device rate: every channel is converted to it.
pub const RATE: u32 = 48_000;
/// At most this many frames per round (80 ms, the ring's look-ahead).
const BATCH: usize = 48 * 80;
/// The device stays on this long after the last channel closed (a following sound starts without a click).
const LINGER_MS: u64 = 300;

static RUNNING: AtomicBool = AtomicBool::new(false);
/// Master volume (Q15) and mute.
static MASTER: AtomicU16 = AtomicU16::new(32767);
static MUTED: AtomicBool = AtomicBool::new(false);
/// Bytes the device has played and bytes written to it, as the mixer saw them last.
static PLAYED: AtomicU64 = AtomicU64::new(0);
static WRITTEN: AtomicU64 = AtomicU64::new(0);
/// Counts "new frames in an empty channel", so that the thread does not sleep through them.
static KICKS: AtomicU64 = AtomicU64::new(0);

/// Percent (0..=100) to Q15.
pub fn q15(percent: u32) -> u16 {
    (percent.min(100) * 32767 / 100) as u16
}

/// Q15 to percent, rounded.
pub fn percent(q: u16) -> u32 {
    (q as u32 * 100 + 16383) / 32767
}

pub fn master() -> u32 {
    percent(MASTER.load(Ordering::Relaxed))
}

pub fn set_master(percent: u32) {
    MASTER.store(q15(percent), Ordering::Relaxed);
}

pub fn muted() -> bool {
    MUTED.load(Ordering::Relaxed)
}

pub fn set_muted(on: bool) {
    MUTED.store(on, Ordering::Relaxed);
}

pub fn class_volume(class: usize) -> u32 {
    CLASS_VOLUME.get(class).map_or(0, |v| percent(v.load(Ordering::Relaxed)))
}

pub fn set_class_volume(class: usize, percent: u32) {
    if let Some(v) = CLASS_VOLUME.get(class) {
        v.store(q15(percent), Ordering::Relaxed);
    }
}

/// Bytes the device has played so far (for `Stream::drain`).
pub(super) fn played() -> u64 {
    PLAYED.load(Ordering::Acquire)
}

/// New frames in an empty channel: wake the thread.
pub(super) fn kick() {
    KICKS.fetch_add(1, Ordering::Release);
    task::wake(interrupt::key());
}

/// Sleeps until the device has played a buffer or a channel was kicked, at most `ticks` ticks.
pub(super) fn wait(ticks: u64) {
    let (seen, kicks) = (interrupt::completions(), KICKS.load(Ordering::Acquire));
    if interrupt::on() {
        irq::sleep_unless(interrupt::key(), ticks, || {
            interrupt::completions() != seen || KICKS.load(Ordering::Acquire) != kicks
        });
    } else {
        task::sleep(ticks);
    }
}

/// Starts the mixer thread (and the device's stream) unless it runs.
pub(super) fn ensure_running() -> Result<(), &'static str> {
    if RUNNING.swap(true, Ordering::AcqRel) {
        return Ok(());
    }
    let started = HDA.lock().as_mut().ok_or("no sound card").and_then(|h| h.stream_start());
    if let Err(e) = started {
        RUNNING.store(false, Ordering::Release);
        return Err(e);
    }
    task::spawn(run);
    Ok(())
}

fn any_open() -> bool {
    SLOTS.iter().any(|s| s.used.load(Ordering::Acquire))
}

/// Saturates the 32-bit sum to 16 bits after the master volume.
fn finish(sum: &[i32], out: &mut [i16], master: i32) {
    for (o, &s) in out.iter_mut().zip(sum) {
        *o = ((s as i64 * master as i64) >> 15).clamp(i16::MIN as i64, i16::MAX as i64) as i16;
    }
}

/// One round: mixes what the channels have, as far as the device has room. Returns the frames written.
fn round(sum: &mut Vec<i32>, out: &mut Vec<i16>) -> usize {
    let room = HDA.lock().as_mut().map_or(0, |h| h.stream_sync()).min(BATCH);
    if let Some((played, written)) = HDA.lock().as_ref().and_then(|h| h.ring_counts()) {
        PLAYED.store(played, Ordering::Release);
        WRITTEN.store(written, Ordering::Release);
    }
    if room == 0 {
        return 0;
    }
    sum.clear();
    sum.resize(room * 2, 0);
    let mut frames = 0;
    let mut fed = [false; super::channel::CHANNELS];
    for (i, slot) in SLOTS.iter().enumerate() {
        if !slot.used.load(Ordering::Acquire) || slot.paused.load(Ordering::Acquire) {
            continue;
        }
        let class = CLASS_VOLUME[(slot.class.load(Ordering::Relaxed) as usize).min(2)].load(Ordering::Relaxed) as i32;
        let gain = slot.volume.load(Ordering::Relaxed) as i32 * class >> 15;
        let made = slot.queue.lock().as_mut().map_or(0, |q| q.mix_into(sum, gain));
        if made > 0 {
            fed[i] = true;
            frames = frames.max(made);
        }
    }
    if frames == 0 {
        return 0;
    }
    let master = if muted() { 0 } else { MASTER.load(Ordering::Relaxed) as i32 };
    out.clear();
    out.resize(frames * 2, 0);
    finish(&sum[..frames * 2], out, master);
    let written = HDA.lock().as_mut().map_or(0, |h| {
        h.stream_push(out);
        h.ring_counts().map_or(0, |c| c.1)
    });
    WRITTEN.store(written, Ordering::Release);
    for (i, slot) in SLOTS.iter().enumerate() {
        if fed[i] {
            slot.done_at.store(written, Ordering::Release);
        }
    }
    frames
}

fn run() {
    let mut sum = Vec::with_capacity(BATCH * 2);
    let mut out = Vec::with_capacity(BATCH * 2);
    let mut idle = crate::cpu::Deadline::after_ms(LINGER_MS);
    loop {
        round(&mut sum, &mut out);
        jack::poll();
        if any_open() || WRITTEN.load(Ordering::Acquire) > PLAYED.load(Ordering::Acquire) {
            idle = crate::cpu::Deadline::after_ms(LINGER_MS);
        } else if idle.expired() {
            break;
        }
        wait(2);
    }
    if let Some(h) = HDA.lock().as_mut() {
        h.stream_stop();
    }
    PLAYED.store(0, Ordering::Release);
    WRITTEN.store(0, Ordering::Release);
    RUNNING.store(false, Ordering::Release);
    // a channel opened while the device was stopping: start again
    if any_open() {
        let _ = ensure_running();
    }
}

/// Mixing checks for `selftest`: two channels add up, the volume scales, the sum saturates, rates convert.
pub fn selftest() -> bool {
    use super::channel::Queue;
    let queue = |rate: u32, frames: &[i16]| {
        let mut data = alloc::vec![0i16; 2048];
        data[..frames.len()].copy_from_slice(frames);
        Queue { data, read: 0, write: frames.len() as u64 / 2, frac: 0, step: ((rate as u64) << 32) / RATE as u64 }
    };
    let mut sum = alloc::vec![0i32; 8];
    let mut a = queue(48_000, &[1000, -1000, 2000, -2000, 3000, -3000, 4000, -4000]);
    let mut b = queue(48_000, &[30000, 30000, 30000, 30000, -30000, -30000, 100, 100]);
    let added = a.mix_into(&mut sum, 32767) == 4 && b.mix_into(&mut sum, 16384) == 4;
    let mut out = alloc::vec![0i16; 8];
    finish(&sum, &mut out, 32767);
    let near = |v: i16, want: i16| (v as i32 - want as i32).abs() <= 3;
    let mixed = near(out[0], 16000) && near(out[1], 14000) && near(out[4], -12000) && near(out[6], 4050);
    // saturation: two loud channels at full volume stay at the limit
    let mut sum = alloc::vec![0i32; 2];
    queue(48_000, &[30000, -30000]).mix_into(&mut sum, 32767);
    queue(48_000, &[30000, -30000]).mix_into(&mut sum, 32767);
    finish(&sum.clone(), &mut out[..2], 32767);
    let saturated = out[0] == i16::MAX && out[1] == i16::MIN;
    // 24 kHz to 48 kHz: every second frame lies halfway between two source frames
    let mut sum = alloc::vec![0i32; 6];
    let made = queue(24_000, &[0, 0, 1000, -1000, 2000, -2000]).mix_into(&mut sum, 32767);
    let converted = made == 3 && sum[2] == 499 && sum[4] == 999;
    added && mixed && saturated && converted
}
