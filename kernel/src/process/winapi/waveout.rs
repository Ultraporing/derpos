//! winmm wave output (#34) on the kernel's mixer. Every open device has a channel of the mixer and a thread of the
//! program that runs the stub `WaveService`: it moves the samples of the queued buffers into the channel and, when
//! they have been taken, marks them done and tells the program (event, window message or callback function). The
//! buffers and their headers stay in the program's memory; every access checks them again.
//!
//! The handles are slot numbers with a count of use: a program that forges one finds nothing. Without a sound card
//! `multimedia.rs` answers instead.

use super::sync::{EVENT_AUTO, EVENT_MANUAL, STATE};
use super::wavefmt::Format;
use super::*;
use crate::hda::{self, Class, Stream};
use alloc::collections::VecDeque;

const HANDLE: u64 = 0x7400_0000_0000;
/// Devices one program may have open (the mixer has `hda::CHANNELS` in all).
const DEVICES: usize = 4;
/// Buffers queued at once, and the most bytes of one.
const BUFFERS: usize = 256;
const LONGEST: u64 = 16 << 20;
/// Frames converted in one step.
const STEP: usize = 1024;
const SERVICE_STACK: u64 = 256 << 10;

const BADDEVICEID: u64 = 2;
const INVALHANDLE: u64 = 5;
const NOMEM: u64 = 7;
const NOTSUPPORTED: u64 = 8;
const INVALFLAG: u64 = 10;
const INVALPARAM: u64 = 11;
const ALLOCATED: u64 = 4;
const BADFORMAT: u64 = 32;
const STILLPLAYING: u64 = 33;
const UNPREPARED: u64 = 34;

const WOM_OPEN: u32 = 0x3BB;
const WOM_CLOSE: u32 = 0x3BC;
const WOM_DONE: u32 = 0x3BD;

/// `WAVEHDR`: data, length, recorded, user, flags, loops, next, reserved.
const HEADER_SIZE: u64 = 48;
const HEADER_FLAGS: u64 = 24;
const DONE: u32 = 1;
const PREPARED: u32 = 2;
const BEGINLOOP: u32 = 4;
const INQUEUE: u32 = 0x10;

#[derive(Clone, Copy, PartialEq)]
enum Notify {
    None,
    Window(u32),
    Function(u64),
    Event(u64),
}

struct Buffer {
    header: u64,
    data: u64,
    length: usize,
    at: usize,
    /// The device's count of pushed frames at its last one; meaningful once it is all pushed.
    end: u64,
}

struct Device {
    stream: Stream,
    format: Format,
    notify: Notify,
    instance: u64,
    tid: u32,
    /// The service thread's stack at its first callback: every callback frame is built from it.
    top: u64,
    queue: VecDeque<Buffer>,
    /// All samples pushed, not yet all played.
    draining: VecDeque<Buffer>,
    pushed: u64,
    /// `pushed` at the last reset: where the position counts from.
    base: u64,
    paused: bool,
    volume: u32,
}

impl Device {
    /// Frames the mixer has taken. Between two rates it keeps the last one back until the next comes: that one counts.
    fn played(&self) -> u64 {
        let queued = self.stream.queued();
        self.pushed - if queued < 2 { 0 } else { queued }
    }
}

#[derive(Default)]
struct Slot {
    generation: u32,
    device: Option<Device>,
}

#[derive(Default)]
pub(super) struct Waves {
    slots: [Slot; DEVICES],
    stub: u64,
}

impl Waves {
    fn find(&mut self, handle: u64) -> Option<&mut Device> {
        let n = handle.checked_sub(HANDLE)?;
        let slot = self.slots.get_mut((n & 0xFF) as usize)?;
        (n >> 8 == slot.generation as u64).then_some(slot.device.as_mut()?)
    }

    fn of_thread(&self, tid: u32) -> Option<u64> {
        let slots = self.slots.iter().enumerate();
        slots
            .filter(|(_, s)| s.device.as_ref().is_some_and(|d| d.tid == tid))
            .map(|(i, s)| HANDLE + ((s.generation as u64) << 8 | i as u64))
            .next()
    }

    fn remove(&mut self, handle: u64) -> Option<Device> {
        self.find(handle)?;
        let slot = &mut self.slots[(handle - HANDLE) as usize & 0xFF];
        slot.generation = slot.generation.wrapping_add(1);
        slot.device.take()
    }
}

/// What the service thread does after a step under the lock.
enum Step {
    Call(u64, [u64; 4], u64),
    /// Wait for the mixer (something plays) or for a tick (nothing to do).
    Sleep(bool),
    Stop,
}

impl Process {
    /// Tells the program of `message` for a device; a function callback is returned for the caller to run.
    fn wave_notify(
        &mut self,
        notify: Notify,
        handle: u64,
        instance: u64,
        message: u32,
        header: u64,
    ) -> Option<(u64, [u64; 4])> {
        match notify {
            Notify::None => {}
            Notify::Window(id) => crate::gui::native::post(id, message, handle, header),
            Notify::Event(event) => {
                if matches!(self.object_kind(event), Some(EVENT_MANUAL | EVENT_AUTO)) {
                    self.word(event, STATE).store(1, Ordering::Release);
                    self.futex_wake(event, u64::MAX);
                }
            }
            // the fifth argument (the second parameter) is 0: both frames of such a call hold zero there
            Notify::Function(function) => return Some((function, [handle, message as u64, instance, header])),
        }
        None
    }

    fn wave_flags(&mut self, header: u64, clear: u32, set: u32) {
        let flags = self.peek32(header + HEADER_FLAGS);
        self.store_dword(header + HEADER_FLAGS, flags & !clear | set);
    }

    /// `waveOutOpen(&handle, device, &format, callback, instance, flags)`
    fn wave_open(&mut self, rsp: u64, [out, id, format, callback]: [u64; 4]) -> Done {
        let fail = |code| Done::Return(code);
        let (instance, flags) = (self.stack_argument(rsp, 0), self.stack_argument(rsp, 1) as u32);
        if !matches!(id as u32, 0 | u32::MAX) {
            return fail(BADDEVICEID);
        }
        // an extensible description is longer than the plain one; a plain PCM one may end after 16 bytes
        let mut data = [0u8; 40];
        let length = if self.accessible(format, 40, false) { 40 } else { 16 };
        if !self.accessible(format, length, false) {
            return fail(INVALPARAM);
        }
        unsafe { core::ptr::copy_nonoverlapping(format as *const u8, data.as_mut_ptr(), length as usize) }
        let Some(format) = Format::parse(&data) else { return fail(BADFORMAT) };
        // WAVE_FORMAT_QUERY
        if flags & 1 != 0 {
            return fail(0);
        }
        let notify = match flags & 0x7_0000 {
            0 => Notify::None,
            0x1_0000 => match window_of(self, callback) {
                Some(window) => Notify::Window(window),
                None => return fail(INVALPARAM),
            },
            0x3_0000 => Notify::Function(callback),
            0x5_0000 => Notify::Event(callback),
            // CALLBACK_THREAD: threads have no message queue of their own here
            _ => return fail(INVALFLAG),
        };
        if !self.accessible(out, 8, true) {
            return fail(INVALPARAM);
        }
        let Some(index) = self.winx.waves.slots.iter().position(|s| s.device.is_none()) else { return fail(ALLOCATED) };
        let Ok(stream) = Stream::open(Class::Program, format.rate) else { return fail(ALLOCATED) };
        if self.winx.waves.stub == 0 {
            match self.stub_for("WaveService") {
                Ok(stub) => self.winx.waves.stub = stub,
                Err(_) => return fail(NOMEM),
            }
        }
        let handle = HANDLE + ((self.winx.waves.slots[index].generation as u64) << 8 | index as u64);
        let thread = self.create_thread([SERVICE_STACK, self.winx.waves.stub, handle, 0], 0);
        if thread == 0 {
            return fail(NOMEM);
        }
        self.close_object(thread);
        self.winx.waves.slots[index].device = Some(Device {
            stream,
            format,
            notify,
            instance,
            tid: 0,
            top: 0,
            queue: VecDeque::new(),
            draining: VecDeque::new(),
            pushed: 0,
            base: 0,
            paused: false,
            volume: u32::MAX,
        });
        self.store_qword(out, handle);
        match self.wave_notify(notify, handle, instance, WOM_OPEN, 0) {
            Some(call) => self.call_chain(rsp, &[call], Some(0)),
            None => Done::Return(0),
        }
    }

    fn wave_close(&mut self, rsp: u64, handle: u64) -> Done {
        let Some(device) = self.winx.waves.find(handle) else { return Done::Return(INVALHANDLE) };
        if !device.queue.is_empty() || !device.draining.is_empty() {
            return Done::Return(STILLPLAYING);
        }
        let Some(device) = self.winx.waves.remove(handle) else { return Done::Return(INVALHANDLE) };
        match self.wave_notify(device.notify, handle, device.instance, WOM_CLOSE, 0) {
            Some(call) => self.call_chain(rsp, &[call], Some(0)),
            None => Done::Return(0),
        }
    }

    /// `waveOutReset`: stops playing; every queued buffer is done now.
    fn wave_reset(&mut self, rsp: u64, handle: u64) -> Done {
        let Some(device) = self.winx.waves.find(handle) else { return Done::Return(INVALHANDLE) };
        device.stream.flush();
        device.stream.set_paused(false);
        (device.paused, device.base) = (false, device.pushed);
        let (notify, instance) = (device.notify, device.instance);
        let buffers: Vec<u64> = device.draining.drain(..).chain(device.queue.drain(..)).map(|b| b.header).collect();
        let mut calls = Vec::new();
        for header in buffers {
            self.wave_flags(header, INQUEUE, DONE);
            calls.extend(self.wave_notify(notify, handle, instance, WOM_DONE, header));
        }
        self.call_chain(rsp, &calls, Some(0))
    }

    /// `waveOutPrepareHeader`, `waveOutUnprepareHeader` and `waveOutWrite(handle, &header, size)`
    fn wave_header(&mut self, name: &str, [handle, header, size, _]: [u64; 4]) -> u64 {
        if self.winx.waves.find(handle).is_none() {
            return INVALHANDLE;
        }
        if size < HEADER_SIZE || !self.accessible(header, HEADER_SIZE, true) {
            return INVALPARAM;
        }
        let flags = self.peek32(header + HEADER_FLAGS);
        let (data, length) = (self.peek64(header), self.peek32(header + 8) as u64);
        match name {
            "waveOutPrepareHeader" => self.wave_flags(header, DONE, PREPARED),
            "waveOutUnprepareHeader" if flags & INQUEUE != 0 => return STILLPLAYING,
            "waveOutUnprepareHeader" => self.wave_flags(header, PREPARED, 0),
            _ => {
                if flags & PREPARED == 0 {
                    return UNPREPARED;
                }
                // WHDR_BEGINLOOP: repeating is not provided, and playing such a buffer once would be wrong
                if flags & BEGINLOOP != 0 && self.peek32(header + 28) > 1 {
                    return NOTSUPPORTED;
                }
                if length > LONGEST || !self.accessible(data, length, false) {
                    return INVALPARAM;
                }
                let Some(device) = self.winx.waves.find(handle) else { return INVALHANDLE };
                let queued = |b: &Buffer| b.header == header;
                if device.queue.iter().chain(&device.draining).any(queued) {
                    return STILLPLAYING;
                }
                if device.queue.len() + device.draining.len() >= BUFFERS {
                    return NOMEM;
                }
                device.queue.push_back(Buffer { header, data, length: length as usize, at: 0, end: 0 });
                self.wave_flags(header, DONE, INQUEUE);
            }
        }
        0
    }

    /// `waveOutGetPosition(handle, &MMTIME, size)`: how much was played since the last reset.
    fn wave_position(&mut self, [handle, time, size, _]: [u64; 4]) -> u64 {
        let Some(device) = self.winx.waves.find(handle) else { return INVALHANDLE };
        let played = device.played().saturating_sub(device.base);
        let format = device.format;
        if size < 8 || !self.accessible(time, 8, true) {
            return INVALPARAM;
        }
        // TIME_MS, TIME_SAMPLES, else TIME_BYTES
        let kind = self.peek32(time);
        let (kind, value) = match kind {
            1 => (1, played * 1000 / format.rate as u64),
            2 => (2, played),
            _ => (4, played * format.block() as u64),
        };
        self.store_dword(time, kind);
        self.store_dword(time + 4, value as u32);
        0
    }

    /// `waveOutGetDevCaps(device or handle, &caps, size)`
    fn wave_caps(&mut self, [device, caps, size, _]: [u64; 4], wide: bool) -> u64 {
        if !matches!(device as u32, 0 | u32::MAX) && self.winx.waves.find(device).is_none() {
            return BADDEVICEID;
        }
        let name = "DerpOS audio";
        let mut data = alloc::vec![1u8, 0, 1, 0, 0, 1, 0, 0];
        if wide {
            data.extend(name.encode_utf16().flat_map(u16::to_le_bytes));
            data.resize(8 + 64, 0);
        } else {
            data.extend_from_slice(name.as_bytes());
            data.resize(8 + 32, 0);
        }
        // all the usual formats, two channels, volume for each side
        data.extend_from_slice(&0xFFFF_u32.to_le_bytes());
        data.extend_from_slice(&[2, 0, 0, 0]);
        data.extend_from_slice(&0xC_u32.to_le_bytes());
        data.truncate(size.min(data.len() as u64) as usize);
        if self.copy_out(caps, &data).is_err() { INVALPARAM } else { 0 }
    }

    /// One step of a device's service thread, under the lock.
    fn wave_step(&mut self, handle: u64) -> Step {
        let tid = task::current_tid();
        let mut samples = Vec::new();
        loop {
            let Some(device) = self.winx.waves.find(handle).filter(|d| d.tid == tid) else { return Step::Stop };
            if device.paused {
                return Step::Sleep(false);
            }
            let (format, room) = (device.format, device.stream.room().min(STEP));
            let Some(buffer) = device.queue.front() else { break };
            let left = (buffer.length - buffer.at) / format.block();
            let frames = left.min(room);
            let (from, bytes) = (buffer.data + buffer.at as u64, frames * format.block());
            if left > 0 && frames == 0 {
                break;
            }
            samples.clear();
            // the program may have freed the buffer since it wrote it: then it is skipped
            let readable = frames > 0 && self.accessible(from, bytes as u64, false);
            if readable {
                format.convert(unsafe { core::slice::from_raw_parts(from as *const u8, bytes) }, &mut samples);
            }
            let Some(device) = self.winx.waves.find(handle) else { return Step::Stop };
            let taken = device.stream.push(&samples);
            device.pushed += taken as u64;
            let Some(buffer) = device.queue.front_mut() else { break };
            buffer.at += taken * format.block();
            if !readable || buffer.length - buffer.at < format.block() {
                buffer.end = device.pushed;
                let done = device.queue.pop_front();
                device.draining.extend(done);
            }
        }
        loop {
            let Some(device) = self.winx.waves.find(handle) else { return Step::Stop };
            let played = device.played();
            let Some(buffer) = device.draining.front().filter(|b| b.end <= played) else {
                return Step::Sleep(!device.draining.is_empty());
            };
            let (header, notify, instance) = (buffer.header, device.notify, device.instance);
            device.draining.pop_front();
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

    /// `WaveService`: the function of a device's thread. Runs without the process lock, taken around each step.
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
    if name == "WaveService" {
        return p.wave_service(rsp, a[0]);
    }
    if !name.starts_with("waveOut") || !hda::present() {
        return Done::Next;
    }
    let result = match name {
        "waveOutGetNumDevs" => 1,
        "waveOutOpen" => return p.wave_open(rsp, a),
        "waveOutClose" => return p.wave_close(rsp, a[0]),
        "waveOutReset" => return p.wave_reset(rsp, a[0]),
        "waveOutPrepareHeader" | "waveOutUnprepareHeader" | "waveOutWrite" => p.wave_header(name, a),
        "waveOutPause" | "waveOutRestart" => match p.winx.waves.find(a[0]) {
            Some(device) => {
                device.paused = name == "waveOutPause";
                device.stream.set_paused(device.paused);
                0
            }
            None => INVALHANDLE,
        },
        "waveOutGetPosition" => p.wave_position(a),
        "waveOutGetDevCapsW" | "waveOutGetDevCapsA" => p.wave_caps(a, name.ends_with('W')),
        "waveOutSetVolume" => match p.winx.waves.find(a[0]) {
            Some(device) => {
                // the low word is the left side, the high word the right: the channel has one volume
                device.volume = a[1] as u32;
                device.stream.set_volume(((a[1] as u32 & 0xFFFF).max(a[1] as u32 >> 16) * 100 + 0x7FFF) / 0xFFFF);
                0
            }
            None => BADDEVICEID,
        },
        "waveOutGetVolume" => {
            let volume = p.winx.waves.find(a[0]).map(|d| d.volume);
            match volume {
                Some(volume) if p.accessible(a[1], 4, true) => {
                    p.store_dword(a[1], volume);
                    0
                }
                Some(_) => INVALPARAM,
                None => BADDEVICEID,
            }
        }
        "waveOutMessage" => NOTSUPPORTED,
        _ => return Done::Next,
    };
    Done::Return(result)
}
