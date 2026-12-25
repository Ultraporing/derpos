//! `WaveService`, the function of a wave device's thread (`waveout.rs`): it pushes the samples of the queued buffers
//! into the mixer's channel and reports the buffers that were played.

use super::waveout::{DONE, INQUEUE, WOM_DONE};
use super::*;
use crate::hda;

/// Frames converted in one go.
const STEP: usize = 1024;
/// Buffers or passes of a loop taken in one step, so that tiny looped buffers do not hold the lock for long.
const PIECES: usize = 256;

/// What the service thread does after a step under the lock.
enum Step {
    Call(u64, [u64; 4], u64),
    /// Wait for the mixer (something plays) or for a tick (nothing to do).
    Sleep(bool),
    Stop,
}

impl Process {
    /// Fills the channel from the queue; false when the device is gone.
    fn wave_feed(&mut self, handle: u64) -> bool {
        let mut samples = Vec::new();
        for _ in 0..PIECES {
            let Some(device) = self.winx.waves.find(handle) else { return false };
            let (format, room) = (device.format, device.stream.room().min(STEP));
            let Some(buffer) = device.queue.next() else { break };
            let left = (buffer.length - buffer.at) / format.block();
            let frames = left.min(room);
            if left > 0 && frames == 0 {
                break;
            }
            let (from, bytes) = (buffer.data + buffer.at as u64, frames * format.block());
            samples.clear();
            // the program may have freed the buffer since it wrote it: then it is skipped
            let readable = frames > 0 && self.accessible(from, bytes as u64, false);
            if readable {
                format.convert(unsafe { core::slice::from_raw_parts(from as *const u8, bytes) }, &mut samples);
            }
            let Some(device) = self.winx.waves.find(handle) else { return false };
            let taken = device.stream.push(&samples);
            device.pushed += taken as u64;
            device.queue.took(taken * format.block());
            if !readable || buffer.length - buffer.at - taken * format.block() < format.block() {
                device.queue.advance(device.pushed);
            }
        }
        true
    }

    /// One step of a device's service thread, under the lock.
    fn wave_step(&mut self, handle: u64) -> Step {
        let tid = task::current_tid();
        let Some(device) = self.winx.waves.find(handle).filter(|d| d.tid == tid) else { return Step::Stop };
        if device.paused {
            return Step::Sleep(false);
        }
        if !self.wave_feed(handle) {
            return Step::Stop;
        }
        loop {
            let Some(device) = self.winx.waves.find(handle) else { return Step::Stop };
            let played = device.played();
            let Some(header) = device.queue.done(played) else {
                return Step::Sleep(device.queue.is_draining());
            };
            let (notify, instance) = (device.notify, device.instance);
            self.wave_flags(header, INQUEUE, DONE);
            if let Some((function, args)) = self.wave_notify(notify, handle, instance, WOM_DONE, header) {
                // the callback returns to the stub, which goes on with the device; above the return address lie
                // the shadow space and the fifth argument (0)
                // each return leaves the stack lower than it was: start from the first one, so that it does not run out
                let now = self.peek64(task::gs_base() + 8);
                let Some(device) = self.winx.waves.find(handle) else { return Step::Stop };
                if device.top == 0 {
                    device.top = now;
                }
                let top = device.top;
                let at = top.wrapping_sub(0x38);
                let mut frame = [0u8; 0x30];
                frame[..8].copy_from_slice(&self.winx.waves.stub.to_le_bytes());
                if top % 16 != 0 || self.copy_out(at, &frame).is_err() {
                    return Step::Stop;
                }
                return Step::Call(function, args, at);
            }
        }
    }

    /// Runs without the process lock, taken around each step.
    fn wave_service(&mut self, rsp: u64, argument: u64) -> Done {
        let tid = task::current_tid();
        self.own.lock();
        // the first call names the device; the stub's `ret` after a callback loses that: then the thread finds it
        let mut handle = self.winx.waves.of_thread(tid);
        if handle.is_none()
            && let Some(device) = self.winx.waves.find(argument).filter(|d| d.tid == 0)
        {
            device.tid = tid;
            handle = Some(argument);
        }
        self.own.unlock();
        let handle = handle.unwrap_or(0);
        loop {
            self.own.lock();
            let step = self.wave_step(handle);
            self.own.unlock();
            match step {
                Step::Call(function, args, at) => return Done::Enter(function, at, args),
                Step::Sleep(true) => hda::wait(1),
                Step::Sleep(false) => task::sleep(1),
                Step::Stop => break,
            }
            if self.interrupted() {
                break;
            }
        }
        self.own.lock();
        let done = self.end_thread(rsp, 0, Vec::new());
        // `dispatch` takes the lock itself to end a thread that runs without it
        self.own.unlock();
        done
    }
}

pub(super) fn call(p: &mut Process, rsp: u64, name: &str, a: [u64; 4]) -> Done {
    match name {
        "WaveService" => p.wave_service(rsp, a[0]),
        _ => Done::Next,
    }
}
