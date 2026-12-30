//! `IDirectSoundBuffer8`: a sound's samples in the program's memory with its place, volume, pan and rate. The buffers
//! are a list the mixer thread walks; duplicates share their samples. The primary buffer has none: its volume is that
//! of everything.

use crate::device::Device;
use crate::mix::{self, FULL, MASTER, WRITTEN};
use crate::*;
use core::ptr::null_mut;
use core::sync::atomic::{AtomicU32, Ordering};

pub const PRIMARY: u32 = 1;
const HARDWARE: u32 = 4;
const SOFTWARE: u32 = 8;
const CTRL_FREQUENCY: u32 = 0x20;
const CTRL_PAN: u32 = 0x40;
const CTRL_VOLUME: u32 = 0x80;
/// The most bytes of one buffer.
pub const LARGEST: u32 = 16 << 20;
const MAGIC: u32 = 0x4453_4246;
/// Room in front of the samples for their count of users.
const SHARED_HEAD: usize = 16;

const IID_BUFFER: u128 = guid_of(0x279A_FA85, 0x4981, 0x11CE, 0xA521_0020_AF0B_E560);
const IID_BUFFER8: u128 = guid_of(0x6825_A449, 0x7524, 0x4D82, 0x920F_50E3_6AB3_AB1E);

/// The fields of a `WAVEFORMATEX` that matter.
#[derive(Clone, Copy)]
pub struct Format {
    pub rate: u32,
    pub channels: u16,
    pub bits: u16,
}

impl Format {
    pub fn block(&self) -> u32 {
        self.channels as u32 * self.bits as u32 / 8
    }

    /// PCM of 8 or 16 bits, mono or stereo, also as `WAVEFORMATEXTENSIBLE`.
    ///
    /// # Safety
    /// `at` is null or a `WAVEFORMATEX` of the program.
    pub unsafe fn read(at: *const u8) -> Option<Format> {
        if at.is_null() {
            return None;
        }
        // SAFETY: 16 bytes every description has; an extensible one says that it is longer
        let word = |o: usize| unsafe { core::ptr::read_unaligned(at.add(o) as *const u16) };
        let (mut tag, channels, bits) = (word(0), word(2), word(14));
        let rate = word(4) as u32 | (word(6) as u32) << 16;
        if tag == 0xFFFE && word(16) >= 22 {
            tag = word(24);
        }
        let known = tag == 1 && matches!(channels, 1 | 2) && matches!(bits, 8 | 16);
        (known && (100..=200_000).contains(&rate)).then_some(Format { rate, channels, bits })
    }

    /// The `WAVEFORMATEX`, which is nine 16 bit words.
    fn words(&self) -> [u16; 9] {
        let block = self.block();
        let average = self.rate * block;
        let (rate, rate_high) = (self.rate as u16, (self.rate >> 16) as u16);
        let (average, average_high) = (average as u16, (average >> 16) as u16);
        [1, self.channels, rate, rate_high, average, average_high, block as u16, self.bits, 0]
    }
}

#[repr(C)]
pub struct Buffer {
    table: &'static Table,
    magic: u32,
    references: AtomicU32,
    next: *mut Buffer,
    previous: *mut Buffer,
    pub device: *const Device,
    /// The users' count, then the samples; null for the primary buffer.
    shared: *mut u8,
    bytes: u32,
    flags: u32,
    format: Format,
    pub frequency: u32,
    volume: i32,
    pan: i32,
    playing: bool,
    pub looping: bool,
    /// The next frame the mixer takes, and its 16 bit fraction.
    pub position: u32,
    pub fraction: u32,
    /// `WRITTEN` when it last started: nothing queued before is of this buffer.
    started: u32,
    /// All frames of a sound played once were mixed, the last one before frame `end_at` of the output.
    pub ended: bool,
    pub end_at: u32,
}

static mut FIRST: *mut Buffer = null_mut();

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
    fn frame_of(&self, offset: u32) -> u32 {
        offset.checked_div(self.format.block()).unwrap_or(0)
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
    fn heard(&mut self) -> u32 {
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

fn release_samples(shared: *mut u8) {
    // SAFETY: null, or samples with a count of users
    unsafe {
        if !shared.is_null() && (*(shared as *mut AtomicU32)).fetch_sub(1, Ordering::AcqRel) == 1 {
            sys::free(shared);
        }
    }
}

/// # Safety
/// `this` is null or a pointer the program got from this DLL and has not released.
unsafe fn this<'a>(this: *mut u8) -> Option<&'a mut Buffer> {
    // SAFETY: the caller's promise; the mark catches a pointer to something else
    unsafe { (this as *mut Buffer).as_mut() }.filter(|b| b.magic == MAGIC)
}

/// Every method: the buffer behind `this`, or DSERR_INVALIDPARAM.
macro_rules! methods {
    ($(fn $name:ident($b:ident $(, $arg:ident: $type:ty)*) $body:block)*) => {$(
        unsafe extern "system" fn $name(object: *mut u8 $(, $arg: $type)*) -> u32 {
            // SAFETY: a method is called on the object whose table it is in
            match unsafe { this(object) } {
                Some($b) => $body,
                None => INVALIDPARAM,
            }
        }
    )*};
}

methods! {
    fn query_interface(b, iid: *const u8, out: *mut *mut Buffer) {
        // SAFETY: the program's GUID and place for the interface
        unsafe {
            let known = matches!(guid(iid), IID_UNKNOWN | IID_BUFFER | IID_BUFFER8);
            if known {
                b.references.fetch_add(1, Ordering::Relaxed);
            }
            let result = if known { b as *mut Buffer } else { null_mut() };
            if !put(out, result) { INVALIDPARAM } else if known { OK } else { NOINTERFACE }
        }
    }
    fn add_ref(b) {
        b.references.fetch_add(1, Ordering::Relaxed) + 1
    }
    fn release(b) {
        let left = b.references.fetch_sub(1, Ordering::AcqRel) - 1;
        if left == 0 {
            destroy(b);
        }
        left
    }
    fn get_caps(b, caps: *mut [u32; 5]) {
        // SAFETY: DSBCAPS of the program: size, flags, bytes, unlock rate, CPU overhead
        unsafe {
            if caps.is_null() || core::ptr::read_unaligned(caps as *const u32) < 20 {
                return INVALIDPARAM;
            }
            put(caps, [20, b.flags, b.bytes, 0, 0]);
        }
        OK
    }
    fn get_current_position(b, play: *mut u32, write: *mut u32) {
        let (heard, mixed) = {
            let _guard = sys::lock();
            let block = b.format.block();
            let heard = b.heard() * block;
            let mixed = if b.playing && !b.ended { b.position % b.frames().max(1) * block } else { heard };
            (heard, mixed)
        };
        // SAFETY: either may be null
        unsafe {
            put(play, heard);
            put(write, mixed);
        }
        OK
    }
    fn get_format(b, format: *mut u8, size: u32, written: *mut u32) {
        let data = b.format.words();
        let length = size_of_val(&data);
        let count = (size as usize).min(length);
        // SAFETY: `size` bytes of the program, or a null pointer to ask for the size
        unsafe {
            if format.is_null() {
                if !put(written, length as u32) {
                    return INVALIDPARAM;
                }
                return OK;
            }
            for (i, byte) in data.iter().flat_map(|w| w.to_le_bytes()).take(count).enumerate() {
                format.add(i).write(byte);
            }
            put(written, count as u32);
        }
        OK
    }
    fn get_volume(b, out: *mut i32) {
        control(b, CTRL_VOLUME, out, b.volume)
    }
    fn get_pan(b, out: *mut i32) {
        control(b, CTRL_PAN, out, b.pan)
    }
    fn get_frequency(b, out: *mut u32) {
        control(b, CTRL_FREQUENCY, out, b.frequency)
    }
    fn get_status(b, out: *mut u32) {
        let status = {
            let _guard = sys::lock();
            b.heard();
            match (b.playing, b.looping) {
                (false, _) => 0,
                (true, false) => 1,
                (true, true) => 5,
            }
        };
        // SAFETY: the program's place for it
        if unsafe { put(out, status) } { OK } else { INVALIDPARAM }
    }
    fn initialize(b, _device: *mut u8, _description: *const u8) {
        let _ = b;
        ALREADYINITIALIZED
    }
    fn lock(b, offset: u32, bytes: u32, first: *mut *mut u8, first_bytes: *mut u32,
            second: *mut *mut u8, second_bytes: *mut u32, flags: u32) {
        if b.shared.is_null() {
            return PRIOLEVELNEEDED;
        }
        // DSBLOCK_FROMWRITECURSOR and DSBLOCK_ENTIREBUFFER
        let offset = if flags & 1 != 0 {
            let _guard = sys::lock();
            b.heard();
            let mixed = b.position % b.frames().max(1);
            mixed * b.format.block()
        } else {
            offset
        };
        let bytes = if flags & 2 != 0 { b.bytes } else { bytes };
        if offset >= b.bytes || bytes == 0 || bytes > b.bytes || first.is_null() || first_bytes.is_null() {
            return INVALIDPARAM;
        }
        let head = bytes.min(b.bytes - offset);
        let tail = if second.is_null() || second_bytes.is_null() { 0 } else { bytes - head };
        // SAFETY: parts of the samples, and the program's places for them
        unsafe {
            let data = b.shared.add(SHARED_HEAD);
            put(first, data.add(offset as usize));
            put(first_bytes, head);
            put(second, if tail != 0 { data } else { null_mut() });
            put(second_bytes, tail);
        }
        OK
    }
    fn play(b, _reserved: u32, _priority: u32, flags: u32) {
        let _guard = sys::lock();
        b.heard();
        b.looping = flags & 1 != 0;
        if !b.shared.is_null() && !mix::start() {
            return OUTOFMEMORY;
        }
        if b.ended {
            (b.position, b.fraction, b.ended) = (0, 0, false);
            b.playing = false;
        }
        if !b.playing {
            b.playing = true;
            b.started = WRITTEN.load(Ordering::Relaxed);
        }
        OK
    }
    fn set_current_position(b, offset: u32) {
        if offset >= b.bytes {
            return INVALIDPARAM;
        }
        let _guard = sys::lock();
        (b.position, b.fraction, b.ended) = (b.frame_of(offset), 0, false);
        b.started = WRITTEN.load(Ordering::Relaxed);
        OK
    }
    fn set_format(b, format: *const u8) {
        if !b.shared.is_null() {
            return INVALIDCALL;
        }
        // SAFETY: the program's description
        match unsafe { Format::read(format) } {
            Some(format) => {
                b.format = format;
                OK
            }
            None => BADFORMAT,
        }
    }
    fn set_volume(b, volume: i32) {
        if b.flags & CTRL_VOLUME == 0 {
            return CONTROLUNAVAIL;
        }
        if !(-10_000..=0).contains(&volume) {
            return INVALIDPARAM;
        }
        b.volume = volume;
        if b.shared.is_null() {
            MASTER.store(if volume <= -10_000 { 0 } else { mix::gain((-volume) as u32).min(FULL) }, Ordering::Relaxed);
        }
        OK
    }
    fn set_pan(b, pan: i32) {
        if b.flags & CTRL_PAN == 0 {
            return CONTROLUNAVAIL;
        }
        if !(-10_000..=10_000).contains(&pan) {
            return INVALIDPARAM;
        }
        b.pan = pan;
        OK
    }
    fn set_frequency(b, frequency: u32) {
        if b.flags & CTRL_FREQUENCY == 0 || b.shared.is_null() {
            return CONTROLUNAVAIL;
        }
        // DSBFREQUENCY_ORIGINAL is 0
        if frequency != 0 && !(100..=200_000).contains(&frequency) {
            return INVALIDPARAM;
        }
        let _guard = sys::lock();
        b.frequency = if frequency == 0 { b.format.rate } else { frequency };
        OK
    }
    fn stop(b) {
        let _guard = sys::lock();
        // it goes on from what was heard, not from what was mixed
        let heard = b.heard();
        if b.playing {
            (b.playing, b.ended, b.position) = (false, false, heard);
        }
        OK
    }
    fn unlock(b, first: *const u8, _first_bytes: u32, _second: *const u8, _second_bytes: u32) {
        // the program wrote into the samples themselves: nothing to copy
        let data = b.shared.wrapping_add(SHARED_HEAD) as usize;
        let inside = !b.shared.is_null() && (first as usize).wrapping_sub(data) < b.bytes as usize;
        if inside { OK } else { INVALIDPARAM }
    }
    fn restore(b) {
        let _ = b;
        OK
    }
    fn set_fx(b, _count: u32, _effects: *const u8, _results: *mut u32) {
        let _ = b;
        UNSUPPORTED
    }
    fn acquire_resources(b, _flags: u32, _count: u32, _results: *mut u32) {
        let _ = b;
        UNSUPPORTED
    }
    fn get_object_in_path(b, _object: *const u8, _index: u32, _iid: *const u8, _out: *mut *mut u8) {
        let _ = b;
        UNSUPPORTED
    }
}

/// A getter of a control the buffer must have been made with.
fn control<T>(b: &Buffer, flag: u32, out: *mut T, value: T) -> u32 {
    if b.flags & flag == 0 {
        return CONTROLUNAVAIL;
    }
    // SAFETY: the program's place for it
    if unsafe { put(out, value) } { OK } else { INVALIDPARAM }
}

fn destroy(b: &mut Buffer) {
    {
        let _guard = sys::lock();
        b.magic = 0;
        // SAFETY: the list under the lock
        unsafe {
            if b.previous.is_null() {
                FIRST = b.next;
            } else {
                (*b.previous).next = b.next;
            }
            if !b.next.is_null() {
                (*b.next).previous = b.previous;
            }
        }
    }
    release_samples(b.shared);
    // SAFETY: out of the list, and the program released its last reference
    unsafe { sys::free(b as *mut Buffer as *mut u8) };
}

type Method<A> = unsafe extern "system" fn(*mut u8, A) -> u32;
type Plain = unsafe extern "system" fn(*mut u8) -> u32;

/// The methods in the order of `IDirectSoundBuffer8`.
#[repr(C)]
struct Table {
    query_interface: unsafe extern "system" fn(*mut u8, *const u8, *mut *mut Buffer) -> u32,
    add_ref: Plain,
    release: Plain,
    get_caps: Method<*mut [u32; 5]>,
    get_current_position: unsafe extern "system" fn(*mut u8, *mut u32, *mut u32) -> u32,
    get_format: unsafe extern "system" fn(*mut u8, *mut u8, u32, *mut u32) -> u32,
    get_volume: Method<*mut i32>,
    get_pan: Method<*mut i32>,
    get_frequency: Method<*mut u32>,
    get_status: Method<*mut u32>,
    initialize: unsafe extern "system" fn(*mut u8, *mut u8, *const u8) -> u32,
    lock: unsafe extern "system" fn(*mut u8, u32, u32, *mut *mut u8, *mut u32, *mut *mut u8, *mut u32, u32) -> u32,
    play: unsafe extern "system" fn(*mut u8, u32, u32, u32) -> u32,
    set_current_position: Method<u32>,
    set_format: Method<*const u8>,
    set_volume: Method<i32>,
    set_pan: Method<i32>,
    set_frequency: Method<u32>,
    stop: Plain,
    unlock: unsafe extern "system" fn(*mut u8, *const u8, u32, *const u8, u32) -> u32,
    restore: Plain,
    set_fx: unsafe extern "system" fn(*mut u8, u32, *const u8, *mut u32) -> u32,
    acquire_resources: unsafe extern "system" fn(*mut u8, u32, u32, *mut u32) -> u32,
    get_object_in_path: unsafe extern "system" fn(*mut u8, *const u8, u32, *const u8, *mut *mut u8) -> u32,
}

static TABLE: Table = Table {
    query_interface,
    add_ref,
    release,
    get_caps,
    get_current_position,
    get_format,
    get_volume,
    get_pan,
    get_frequency,
    get_status,
    initialize,
    lock,
    play,
    set_current_position,
    set_format,
    set_volume,
    set_pan,
    set_frequency,
    stop,
    unlock,
    restore,
    set_fx,
    acquire_resources,
    get_object_in_path,
};
