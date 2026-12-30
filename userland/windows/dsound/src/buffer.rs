//! A sound samples in the program's memory with its place, volume, pan and rate. The buffers
//! are a list the mixer thread walks; duplicates share their samples. The primary buffer has none: its volume is that
//! of everything.

use crate::device::Device;
use crate::format::Format;
use crate::methods::{TABLE, Table, this};
use crate::mix::{self, WRITTEN};
use crate::sys;
use core::ptr::null_mut;
use core::sync::atomic::{AtomicU32, Ordering};

pub const PRIMARY: u32 = 1;
const HARDWARE: u32 = 4;
const SOFTWARE: u32 = 8;
pub const CTRL_FREQUENCY: u32 = 0x20;
pub const CTRL_PAN: u32 = 0x40;
pub const CTRL_VOLUME: u32 = 0x80;
/// The most bytes of one buffer.
pub const LARGEST: u32 = 16 << 20;
pub const MAGIC: u32 = 0x4453_4246;
/// Room in front of the samples for their count of users.
pub const SHARED_HEAD: usize = 16;

#[repr(C)]
pub struct Buffer {
    pub table: &'static Table,
    pub magic: u32,
    pub references: AtomicU32,
    pub next: *mut Buffer,
    pub previous: *mut Buffer,
    pub device: *const Device,
    /// The users' count, then the samples; null for the primary buffer.
    pub shared: *mut u8,
    pub bytes: u32,
    pub flags: u32,
    pub format: Format,
    pub frequency: u32,
    pub volume: i32,
    pub pan: i32,
    pub playing: bool,
    pub looping: bool,
    /// The next frame the mixer takes, and its 16 bit fraction.
    pub position: u32,
    pub fraction: u32,
    /// `WRITTEN` when it last started: nothing queued before is of this buffer.
    pub started: u32,
    /// All frames of a sound played once were mixed, the last one before frame `end_at` of the output.
    pub ended: bool,
    pub end_at: u32,
}

pub static mut FIRST: *mut Buffer = null_mut();

/// Calls `work` for every playing buffer. The lock is held.
pub fn each_playing(mut work: impl FnMut(&mut Buffer)) {
    // SAFETY: the list holds live buffers and changes only under the lock
    unsafe {
        let mut at = FIRST;
        while !at.is_null() {
            if (*at).playing && !(*at).shared.is_null() {
                work(&mut *at);
            }
            at = (*at).next;
        }
    }
}

pub fn any_playing() -> bool {
    let mut any = false;
    each_playing(|b| any |= !b.ended);
    any
}

/// A device goes: its buffers fall silent. The lock is held.
pub fn silence(device: *const Device) {
    each_playing(|b| {
        if b.device == device {
            b.playing = false;
        }
    });
}

impl Buffer {
    /// The frame that holds byte `offset`. (A block is never 0; a plain division would bring in core's panic code,
    /// which needs a C runtime.)
    pub fn frame_of(&self, offset: u32) -> u32 {
        offset.checked_div(self.format.block()).unwrap_or(0)
    }

    /// The frame the mixer takes next. A sound played once that is all mixed stays at its last frame: going back to
    /// 0 would tell the program that all of it may be written again.
    pub fn write_frame(&self) -> u32 {
        let frames = self.frames().max(1);
        if self.looping { self.position % frames } else { self.position.min(frames - 1) }
    }

    pub fn frames(&self) -> u32 {
        if self.shared.is_null() { 0 } else { self.frame_of(self.bytes) }
    }

    /// The left and right sample of frame `n` < `frames()`, in 16 bits.
    pub fn frame(&self, n: u32) -> (i32, i32) {
        let channels = self.format.channels as usize;
        // SAFETY: inside the samples: `n` is below the number of whole frames
        unsafe {
            let at = self.shared.add(SHARED_HEAD + n as usize * self.format.block() as usize);
            let sample = |c: usize| match self.format.bits {
                8 => (at.add(c).read() as i32 - 128) << 8,
                _ => core::ptr::read_unaligned(at.add(c * 2) as *const i16) as i32,
            };
            (sample(0), sample(channels - 1))
        }
    }

    pub fn gains(&self) -> (u32, u32) {
        let side = |pan: i32| mix::gain((-self.volume + pan.max(0)) as u32);
        (side(self.pan), side(-self.pan))
    }

    /// The frame heard now; ends a sound that was played once when its last frame is out. The lock is held.
    pub fn heard(&mut self) -> u32 {
        if !self.playing {
            return self.position;
        }
        let written = WRITTEN.load(Ordering::Relaxed);
        let queued = mix::queued();
        // frames of this buffer that are mixed but not yet heard
        let behind = if self.ended {
            let left = self.end_at.wrapping_sub(written.wrapping_sub(queued)) as i32;
            if left <= 0 {
                (self.playing, self.ended, self.position, self.fraction) = (false, false, 0, 0);
                return 0;
            }
            left as u32
        } else {
            queued.min(written.wrapping_sub(self.started))
        };
        let back = ((behind as u64 * mix::step(self.frequency) as u64) >> 16) as u32;
        let frames = self.frames().max(1);
        if self.looping {
            (self.position % frames + frames - back % frames) % frames
        } else {
            self.position.saturating_sub(back).min(frames - 1)
        }
    }
}

/// A new buffer in the list, stopped. `shared` null makes `bytes` of silence unless it is the primary buffer.
pub fn create(device: *const Device, flags: u32, bytes: u32, format: Format, shared: *mut u8) -> *mut Buffer {
    let shared = if flags & PRIMARY != 0 {
        null_mut()
    } else if shared.is_null() {
        let new = sys::alloc(SHARED_HEAD + bytes as usize);
        if new.is_null() {
            return null_mut();
        }
        // SAFETY: new memory: one user, and silence (8 bit samples are centred on 128)
        unsafe {
            (new as *mut AtomicU32).write(AtomicU32::new(1));
            if format.bits == 8 {
                for i in 0..bytes as usize {
                    new.add(SHARED_HEAD + i).write(128);
                }
            }
        }
        new
    } else {
        // SAFETY: the samples of a live buffer
        unsafe { (*(shared as *mut AtomicU32)).fetch_add(1, Ordering::Relaxed) };
        shared
    };
    let buffer = sys::alloc(size_of::<Buffer>()) as *mut Buffer;
    if buffer.is_null() {
        release_samples(shared);
        return null_mut();
    }
    let new = Buffer {
        table: &TABLE,
        magic: MAGIC,
        references: AtomicU32::new(1),
        next: null_mut(),
        previous: null_mut(),
        device,
        shared,
        bytes,
        flags: flags & !HARDWARE | SOFTWARE,
        format,
        frequency: format.rate,
        volume: 0,
        pan: 0,
        playing: false,
        looping: false,
        position: 0,
        fraction: 0,
        started: 0,
        ended: false,
        end_at: 0,
    };
    let _guard = sys::lock();
    // SAFETY: new memory of a buffer's size; the list under the lock
    unsafe {
        buffer.write(new);
        (*buffer).next = FIRST;
        if !FIRST.is_null() {
            (*FIRST).previous = buffer;
        }
        FIRST = buffer;
    }
    buffer
}

/// A second buffer on the same samples, with the same settings, stopped.
///
/// # Safety
/// `original` is a live buffer of this DLL.
pub unsafe fn duplicate(device: *const Device, original: *mut u8) -> Option<*mut Buffer> {
    // SAFETY: the caller's promise
    let b = unsafe { this(original) }?;
    if b.shared.is_null() {
        return None;
    }
    let new = create(device, b.flags, b.bytes, b.format, b.shared);
    // SAFETY: just made
    let copy = unsafe { new.as_mut() }?;
    (copy.frequency, copy.volume, copy.pan) = (b.frequency, b.volume, b.pan);
    Some(new)
}

pub fn release_samples(shared: *mut u8) {
    // SAFETY: null, or samples with a count of users
    unsafe {
        if !shared.is_null() && (*(shared as *mut AtomicU32)).fetch_sub(1, Ordering::AcqRel) == 1 {
            sys::free(shared);
        }
    }
}
