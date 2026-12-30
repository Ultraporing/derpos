//! `IDirectSoundBuffer8`: the methods of a buffer (`buffer.rs`) and their table.

use crate::buffer::*;
use crate::format::Format;
use crate::mix::{self, FULL, MASTER, WRITTEN};
use crate::*;
use core::ptr::null_mut;
use core::sync::atomic::Ordering;

const IID_BUFFER: u128 = guid_of(0x279A_FA85, 0x4981, 0x11CE, 0xA521_0020_AF0B_E560);
const IID_BUFFER8: u128 = guid_of(0x6825_A449, 0x7524, 0x4D82, 0x920F_50E3_6AB3_AB1E);

/// # Safety
/// `this` is null or a pointer the program got from this DLL and has not released.
pub unsafe fn this<'a>(this: *mut u8) -> Option<&'a mut Buffer> {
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
            let mixed = if b.playing { b.write_frame() * block } else { heard };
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
            b.write_frame() * b.format.block()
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
        if !crate::device::any_open() {
            return INVALIDCALL;
        }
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
pub struct Table {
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

pub static TABLE: Table = Table {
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
