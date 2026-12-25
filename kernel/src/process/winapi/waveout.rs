//! winmm wave output (#34) on the kernel's mixer. Every open device has a channel of the mixer and a thread of the
//! program that runs the stub `WaveService`: it moves the samples of the queued buffers into the channel and, when
//! they have been taken, marks them done and tells the program (event, window or thread message, or callback
//! function; `waveservice.rs`, the order of the buffers is in `wavequeue.rs`). The
//! buffers and their headers stay in the program's memory; every access checks them again.
//!
//! The handles are slot numbers with a count of use: a program that forges one finds nothing. Without a sound card
//! `multimedia.rs` answers instead.

use super::sync::{EVENT_AUTO, EVENT_MANUAL, STATE};
use super::wavefmt::Format;
use super::wavequeue::{Buffer, Queue};
use super::*;
use crate::hda::{self, Class, Stream};

const HANDLE: u64 = 0x7400_0000_0000;
/// Devices one program may have open (the mixer has `hda::CHANNELS` in all).
const DEVICES: usize = 4;
/// Buffers queued at once, and the most bytes of one.
const BUFFERS: usize = 256;
const LONGEST: u64 = 16 << 20;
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
pub(super) const WOM_DONE: u32 = 0x3BD;

/// `WAVEHDR`: data, length, recorded, user, flags, loops, next, reserved.
const HEADER_SIZE: u64 = 48;
const HEADER_FLAGS: u64 = 24;
pub(super) const DONE: u32 = 1;
const PREPARED: u32 = 2;
const BEGINLOOP: u32 = 4;
const ENDLOOP: u32 = 8;
pub(super) const INQUEUE: u32 = 0x10;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Notify {
    None,
    Window(u32),
    Thread(u32),
    Function(u64),
    Event(u64),
}

pub(super) struct Device {
    pub stream: Stream,
    pub format: Format,
    pub notify: Notify,
    pub instance: u64,
    pub tid: u32,
    /// The service thread's stack at its first callback: every callback frame is built from it.
    pub top: u64,
    pub queue: Queue,
    pub pushed: u64,
    /// `pushed` at the last reset: where the position counts from.
    base: u64,
    pub paused: bool,
    volume: u32,
}

impl Device {
    /// Frames the mixer has taken. Between two rates it keeps the last one back until the next comes: that one counts.
    pub fn played(&self) -> u64 {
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
    pub stub: u64,
}

impl Waves {
    pub fn find(&mut self, handle: u64) -> Option<&mut Device> {
        let n = handle.checked_sub(HANDLE)?;
        let slot = self.slots.get_mut((n & 0xFF) as usize)?;
        (n >> 8 == slot.generation as u64).then_some(slot.device.as_mut()?)
    }

    pub fn of_thread(&self, tid: u32) -> Option<u64> {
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

impl Process {
    /// Tells the program of `message` for a device; a function callback is returned for the caller to run.
    pub(super) fn wave_notify(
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
            Notify::Thread(tid) => {
                self.post_thread_message(tid, message, handle, header);
            }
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

    pub(super) fn wave_flags(&mut self, header: u64, clear: u32, set: u32) {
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
            0x2_0000 => match self.thread_of_program(callback) {
                Some(tid) => Notify::Thread(tid),
                None => return fail(INVALPARAM),
            },
            0x3_0000 => Notify::Function(callback),
            0x5_0000 => Notify::Event(callback),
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
            queue: Queue::default(),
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
        if !device.queue.is_empty() {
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
        let buffers = device.queue.clear();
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
                if length > LONGEST || !self.accessible(data, length, false) {
                    return INVALPARAM;
                }
                let loops = self.peek32(header + 28);
                let Some(device) = self.winx.waves.find(handle) else { return INVALHANDLE };
                if device.queue.contains(header) {
                    return STILLPLAYING;
                }
                if device.queue.len() >= BUFFERS {
                    return NOMEM;
                }
                let (begins_loop, ends_loop) = (flags & BEGINLOOP != 0, flags & ENDLOOP != 0);
                let buffer = Buffer {
                    header,
                    data,
                    length: length as usize,
                    begins_loop,
                    ends_loop,
                    loops,
                    ..Default::default()
                };
                device.queue.write(buffer);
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
}

pub(super) fn call(p: &mut Process, rsp: u64, name: &str, a: [u64; 4]) -> Done {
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
        "waveOutBreakLoop" => match p.winx.waves.find(a[0]) {
            Some(device) => {
                device.queue.break_loop();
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
