//! The exports of `dsound.dll` and `IDirectSound8`, the device that makes the buffers.

use crate::buffer::{self, Buffer, LARGEST, PRIMARY};
use crate::format::Format;
use crate::*;
use core::ptr::null_mut;
use core::sync::atomic::{AtomicU32, Ordering};

/// Devices that are open: they share the channel and the primary volume, which last as long as there is one.
static DEVICES: AtomicU32 = AtomicU32::new(0);
const MAGIC: u32 = 0x4453_4456;
const IID_DIRECTSOUND: u128 = guid_of(0x279A_FA83, 0x4981, 0x11CE, 0xA521_0020_AF0B_E560);
const IID_DIRECTSOUND8: u128 = guid_of(0xC50A_7E93, 0xF395, 0x4834, 0x9EF6_7FA9_9DE5_0966);
/// DSBSIZE_MIN
const SMALLEST: u32 = 4;
/// The primary buffer's format until the program sets one.
const MIXED: Format = Format { rate: mix::RATE, channels: 2, bits: 16 };

/// `DSBUFFERDESC`: what of it is read.
#[repr(C)]
struct Description {
    size: u32,
    flags: u32,
    bytes: u32,
    reserved: u32,
    format: *const u8,
}

#[repr(C)]
pub struct Device {
    table: &'static Table,
    magic: u32,
    references: AtomicU32,
}

/// # Safety
/// `this` is null or a pointer the program got from this DLL and has not released.
unsafe fn this<'a>(this: *mut u8) -> Option<&'a mut Device> {
    // SAFETY: the caller's promise; the mark catches a pointer to something else
    unsafe { (this as *mut Device).as_mut() }.filter(|d| d.magic == MAGIC)
}

pub fn any_open() -> bool {
    DEVICES.load(Ordering::Relaxed) != 0
}

/// Counts a new device in; false without a sound card.
fn join() -> bool {
    let _guard = sys::lock();
    // SAFETY: plain call
    if unsafe { sys::DerpAudioOpen() } == 0 {
        return false;
    }
    if DEVICES.fetch_add(1, Ordering::Relaxed) == 0 {
        mix::MASTER.store(mix::FULL, Ordering::Relaxed);
    }
    true
}

/// Counts a device out; the lock is held.
fn leave() {
    if DEVICES.fetch_sub(1, Ordering::Relaxed) == 1 {
        mix::MASTER.store(mix::FULL, Ordering::Relaxed);
        // SAFETY: plain call
        unsafe { sys::DerpAudioClose() };
    }
}

/// A new device, if there is a sound card.
///
/// # Safety
/// `out` is null or writable.
unsafe fn open(out: *mut *mut Device, outer: usize) -> u32 {
    // SAFETY: the caller's promise
    if !unsafe { put(out, null_mut()) } {
        return INVALIDPARAM;
    }
    if outer != 0 {
        return NOAGGREGATION;
    }
    let device = sys::alloc(size_of::<Device>()) as *mut Device;
    if device.is_null() {
        return OUTOFMEMORY;
    }
    if !join() {
        // SAFETY: just made, and nobody else has it
        unsafe { sys::free(device as *mut u8) };
        return NODRIVER;
    }
    // SAFETY: new memory of a device's size, and `out` as above
    unsafe {
        device.write(Device { table: &TABLE, magic: MAGIC, references: AtomicU32::new(1) });
        put(out, device);
    }
    OK
}

#[unsafe(no_mangle)]
unsafe extern "system" fn DirectSoundCreate(_guid: *const u8, out: *mut *mut Device, outer: usize) -> u32 {
    // SAFETY: the program's place for the device
    unsafe { open(out, outer) }
}

#[unsafe(no_mangle)]
unsafe extern "system" fn DirectSoundCreate8(_guid: *const u8, out: *mut *mut Device, outer: usize) -> u32 {
    // SAFETY: the program's place for the device
    unsafe { open(out, outer) }
}

type Found<C> = unsafe extern "system" fn(*const u8, *const C, *const C, usize) -> i32;

/// There is one device, the primary driver: it has no GUID.
#[unsafe(no_mangle)]
unsafe extern "system" fn DirectSoundEnumerateA(found: Option<Found<u8>>, context: usize) -> u32 {
    let Some(found) = found else { return INVALIDPARAM };
    // SAFETY: the program's callback, with texts that live as long as the DLL
    unsafe { found(core::ptr::null(), c"Primary Sound Driver".as_ptr().cast(), c"".as_ptr().cast(), context) };
    OK
}

#[unsafe(no_mangle)]
unsafe extern "system" fn DirectSoundEnumerateW(found: Option<Found<u16>>, context: usize) -> u32 {
    let Some(found) = found else { return INVALIDPARAM };
    const NAME: &[u8] = b"Primary Sound Driver\0";
    static WIDE: [u16; NAME.len()] = {
        let mut wide = [0u16; NAME.len()];
        let mut i = 0;
        while i < NAME.len() {
            wide[i] = NAME[i] as u16;
            i += 1;
        }
        wide
    };
    // SAFETY: as above
    unsafe { found(core::ptr::null(), WIDE.as_ptr(), WIDE.as_ptr().add(NAME.len() - 1), context) };
    OK
}

unsafe extern "system" fn query_interface(object: *mut u8, iid: *const u8, out: *mut *mut Device) -> u32 {
    // SAFETY: a method of the device; the program's GUID and place
    unsafe {
        let Some(device) = this(object) else { return INVALIDPARAM };
        let known = matches!(guid(iid), IID_UNKNOWN | IID_DIRECTSOUND | IID_DIRECTSOUND8);
        if known {
            device.references.fetch_add(1, Ordering::Relaxed);
        }
        let result = if known { device as *mut Device } else { null_mut() };
        if !put(out, result) {
            INVALIDPARAM
        } else if known {
            OK
        } else {
            NOINTERFACE
        }
    }
}

unsafe extern "system" fn add_ref(object: *mut u8) -> u32 {
    // SAFETY: a method of the device
    unsafe { this(object) }.map_or(0, |d| d.references.fetch_add(1, Ordering::Relaxed) + 1)
}

/// The last release stops the device's buffers; the program still releases them itself.
unsafe extern "system" fn release(object: *mut u8) -> u32 {
    // SAFETY: a method of the device
    let Some(device) = (unsafe { this(object) }) else { return 0 };
    let left = device.references.fetch_sub(1, Ordering::AcqRel) - 1;
    if left == 0 {
        {
            let _guard = sys::lock();
            device.magic = 0;
            buffer::silence(device);
            leave();
        }
        // SAFETY: the last reference is gone
        unsafe { sys::free(object) };
    }
    left
}

unsafe extern "system" fn create_sound_buffer(
    object: *mut u8,
    description: *const Description,
    out: *mut *mut Buffer,
    outer: usize,
) -> u32 {
    // SAFETY: a method of the device; the program's place and description, of which `size` bytes are there
    unsafe {
        let Some(device) = this(object) else { return INVALIDPARAM };
        if !put(out, null_mut()) || description.is_null() {
            return INVALIDPARAM;
        }
        if outer != 0 {
            return NOAGGREGATION;
        }
        // the shortest form ends behind the format's address
        if core::ptr::read_unaligned(description as *const u32) < size_of::<Description>() as u32 {
            return INVALIDPARAM;
        }
        let d = core::ptr::read_unaligned(description);
        let primary = d.flags & PRIMARY != 0;
        let format = if primary {
            if d.bytes != 0 || !d.format.is_null() {
                return INVALIDPARAM;
            }
            MIXED
        } else {
            if d.format.is_null() || !(SMALLEST..=LARGEST).contains(&d.bytes) {
                return INVALIDPARAM;
            }
            let Some(format) = Format::read(d.format) else { return BADFORMAT };
            if d.bytes < format.block() {
                return INVALIDPARAM;
            }
            format
        };
        let new = buffer::create(device, d.flags, d.bytes, format, null_mut());
        if new.is_null() {
            return OUTOFMEMORY;
        }
        put(out, new);
    }
    OK
}

/// `DSCAPS`: any rate, 8 and 16 bits, mono and stereo, everything mixed in software.
unsafe extern "system" fn get_caps(object: *mut u8, caps: *mut u32) -> u32 {
    // SAFETY: a method of the device; DSCAPS of 96 bytes
    unsafe {
        if this(object).is_none() || caps.is_null() || caps.read_unaligned() < 96 {
            return INVALIDPARAM;
        }
        for i in 1..24 {
            caps.add(i).write_unaligned(0);
        }
        // DSCAPS_PRIMARY* and DSCAPS_SECONDARY* formats, the rates, one primary buffer
        for (at, value) in [(1, 0x0F0F), (2, 100), (3, 200_000), (4, 1)] {
            caps.add(at).write_unaligned(value);
        }
    }
    OK
}

unsafe extern "system" fn duplicate_sound_buffer(object: *mut u8, original: *mut u8, out: *mut *mut Buffer) -> u32 {
    // SAFETY: a method of the device; a buffer of the program and its place for the copy
    unsafe {
        let Some(device) = this(object) else { return INVALIDPARAM };
        if !put(out, null_mut()) {
            return INVALIDPARAM;
        }
        match buffer::duplicate(device, original) {
            Some(copy) => {
                put(out, copy);
                OK
            }
            None => INVALIDCALL,
        }
    }
}

unsafe extern "system" fn set_cooperative_level(object: *mut u8, _window: usize, level: u32) -> u32 {
    // SAFETY: a method of the device
    let known = unsafe { this(object) }.is_some() && (1..=4).contains(&level);
    if known { OK } else { INVALIDPARAM }
}

unsafe extern "system" fn compact(object: *mut u8) -> u32 {
    // SAFETY: a method of the device
    if unsafe { this(object) }.is_some() { OK } else { INVALIDPARAM }
}

unsafe extern "system" fn get_speaker_config(object: *mut u8, out: *mut u32) -> u32 {
    // SAFETY: a method of the device; DSSPEAKER_STEREO into the program's place
    let done = unsafe { this(object).is_some() && put(out, 4) };
    if done { OK } else { INVALIDPARAM }
}

unsafe extern "system" fn set_speaker_config(object: *mut u8, _config: u32) -> u32 {
    // SAFETY: a method of the device
    if unsafe { this(object) }.is_some() { OK } else { INVALIDPARAM }
}

unsafe extern "system" fn initialize(_object: *mut u8, _guid: *const u8) -> u32 {
    ALREADYINITIALIZED
}

unsafe extern "system" fn verify_certification(object: *mut u8, out: *mut u32) -> u32 {
    // SAFETY: a method of the device; DS_UNCERTIFIED into the program's place
    let done = unsafe { this(object).is_some() && put(out, 1) };
    if done { OK } else { INVALIDPARAM }
}

type Plain = unsafe extern "system" fn(*mut u8) -> u32;

/// The methods in the order of `IDirectSound8`.
#[repr(C)]
struct Table {
    query_interface: unsafe extern "system" fn(*mut u8, *const u8, *mut *mut Device) -> u32,
    add_ref: Plain,
    release: Plain,
    create_sound_buffer: unsafe extern "system" fn(*mut u8, *const Description, *mut *mut Buffer, usize) -> u32,
    get_caps: unsafe extern "system" fn(*mut u8, *mut u32) -> u32,
    duplicate_sound_buffer: unsafe extern "system" fn(*mut u8, *mut u8, *mut *mut Buffer) -> u32,
    set_cooperative_level: unsafe extern "system" fn(*mut u8, usize, u32) -> u32,
    compact: Plain,
    get_speaker_config: unsafe extern "system" fn(*mut u8, *mut u32) -> u32,
    set_speaker_config: unsafe extern "system" fn(*mut u8, u32) -> u32,
    initialize: unsafe extern "system" fn(*mut u8, *const u8) -> u32,
    verify_certification: unsafe extern "system" fn(*mut u8, *mut u32) -> u32,
}

static TABLE: Table = Table {
    query_interface,
    add_ref,
    release,
    create_sound_buffer,
    get_caps,
    duplicate_sound_buffer,
    set_cooperative_level,
    compact,
    get_speaker_config,
    set_speaker_config,
    initialize,
    verify_certification,
};
