//! `PlaySound` and `sndPlaySound` of winmm, in the program, on `waveOut`: a WAV file, a WAV image in memory or a
//! `WAVE` resource, played at once or in the background, once or in a loop. One sound plays at a time. There are no
//! system sounds, so aliases (and the default sound) fail. What the program passes is read and copied before the
//! lock of the current sound is taken, and its WAV image is walked with checks, so that a bad pointer neither faults
//! nor leaves the lock held.

use crate::resources;
use core::ffi::c_void;
use core::sync::atomic::{AtomicUsize, Ordering};

const ASYNC: u32 = 1;
const MEMORY: u32 = 4;
const LOOP: u32 = 8;
const NOSTOP: u32 = 0x10;
const PURGE: u32 = 0x40;
const APPLICATION: u32 = 0x80;
const ALIAS: u32 = 0x1_0000;
const FILENAME: u32 = 0x2_0000;
const RESOURCE: u32 = 0x4_0004;

/// The most samples taken: one buffer of `waveOutWrite`.
const LONGEST: usize = 16 << 20;
/// Room in a file for what lies around its samples.
const AROUND: usize = 1 << 16;
/// The most parts of a WAV image that are looked at.
const PARTS: usize = 256;
/// The names of a WAV file's parts, as numbers.
const RIFF: u32 = u32::from_le_bytes(*b"RIFF");
const WAVE: u32 = u32::from_le_bytes(*b"WAVE");
const FMT: u32 = u32::from_le_bytes(*b"fmt ");
const SAMPLES: u32 = u32::from_le_bytes(*b"data");

const DONE: u32 = 1;
const BEGIN_AND_END_LOOP: u32 = 4 | 8;

#[repr(C)]
struct Header {
    data: *const u8,
    length: u32,
    recorded: u32,
    user: usize,
    flags: u32,
    loops: u32,
    next: usize,
    reserved: usize,
}

/// A sound, at the start of the memory that holds its file. It lives until the next call stops it.
struct Sound {
    format: [u8; 40],
    length: usize,
    device: isize,
    event: usize,
    stop: AtomicUsize,
    playing: AtomicUsize,
    header: Header,
}

const HEADER: u32 = core::mem::size_of::<Header>() as u32;
/// Where the samples begin in a sound's memory.
const DATA: usize = core::mem::size_of::<Sound>().next_multiple_of(16);

#[link(name = "winmm", kind = "raw-dylib")]
unsafe extern "system" {
    fn waveOutOpen(out: *mut isize, id: u32, format: *const u8, callback: usize, instance: usize, flags: u32) -> u32;
    fn waveOutPrepareHeader(device: isize, header: *mut Header, size: u32) -> u32;
    fn waveOutUnprepareHeader(device: isize, header: *mut Header, size: u32) -> u32;
    fn waveOutWrite(device: isize, header: *mut Header, size: u32) -> u32;
    fn waveOutReset(device: isize) -> u32;
    fn waveOutClose(device: isize) -> u32;
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn VirtualAlloc(address: usize, size: usize, kind: u32, protection: u32) -> usize;
    fn VirtualFree(address: usize, size: usize, kind: u32) -> i32;
    fn CreateEventW(security: usize, manual: i32, set: i32, name: usize) -> usize;
    fn SetEvent(event: usize) -> i32;
    fn WaitForSingleObject(handle: usize, milliseconds: u32) -> u32;
    fn CreateThread(
        security: usize,
        stack: usize,
        function: unsafe extern "system" fn(*mut c_void) -> u32,
        parameter: *mut c_void,
        flags: u32,
        id: *mut u32,
    ) -> usize;
    fn CloseHandle(handle: usize) -> i32;
    fn MultiByteToWideChar(page: u32, flags: u32, from: *const u8, length: i32, to: *mut u16, room: i32) -> i32;
    fn CreateFileW(n: *const u16, access: u32, share: u32, sec: usize, how: u32, flags: u32, like: usize) -> isize;
    fn GetFileSize(file: isize, high: *mut u32) -> u32;
    fn ReadFile(file: isize, buffer: *mut u8, size: u32, read: *mut u32, overlapped: usize) -> i32;
    fn WaitOnAddress(address: *const usize, compare: *const usize, size: usize, milliseconds: u32) -> i32;
    fn WakeByAddressAll(address: *const usize);
    fn IsBadReadPtr(address: *const u8, size: usize) -> i32;
}

/// Held while the sound that plays is stopped and the next one set up.
static LOCK: AtomicUsize = AtomicUsize::new(0);
static CURRENT: AtomicUsize = AtomicUsize::new(0);

fn wait_while(word: &AtomicUsize, value: usize) {
    while word.load(Ordering::Acquire) == value {
        // SAFETY: the word and the value compared with live through the call
        unsafe { WaitOnAddress(word.as_ptr(), &value, size_of::<usize>(), 100) };
    }
}

fn lock() {
    while LOCK.compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed).is_err() {
        wait_while(&LOCK, 1);
    }
}

fn unlock() {
    LOCK.store(0, Ordering::Release);
    unsafe { WakeByAddressAll(LOCK.as_ptr()) };
}

/// Ends the current sound and frees it. Only under `lock`.
unsafe fn stop_current() {
    let sound = CURRENT.swap(0, Ordering::AcqRel) as *mut Sound;
    if sound.is_null() {
        return;
    }
    // SAFETY: only this function frees a sound, and its player is done with it once `playing` is 0
    unsafe {
        (*sound).stop.store(1, Ordering::Release);
        SetEvent((*sound).event);
        wait_while(&(*sound).playing, 1);
        CloseHandle((*sound).event);
        free(sound.cast());
    }
}

fn is_playing() -> bool {
    let sound = CURRENT.load(Ordering::Acquire) as *const Sound;
    // SAFETY: under `lock`, so nobody frees it
    !sound.is_null() && unsafe { (*sound).playing.load(Ordering::Acquire) } == 1
}

/// Waits for the end of the sound (or a stop) and closes its device.
unsafe extern "system" fn player(parameter: *mut c_void) -> u32 {
    let sound = parameter.cast::<Sound>();
    // SAFETY: the sound stays until `playing` is 0; the header is written by the kernel
    unsafe {
        let flags = &raw const (*sound).header.flags;
        while (*sound).stop.load(Ordering::Acquire) == 0 && flags.read_volatile() & DONE == 0 {
            WaitForSingleObject((*sound).event, 100);
        }
        let device = (*sound).device;
        waveOutReset(device);
        waveOutUnprepareHeader(device, &mut (*sound).header, HEADER);
        waveOutClose(device);
        let playing = (*sound).playing.as_ptr();
        (*sound).playing.store(0, Ordering::Release);
        WakeByAddressAll(playing);
    }
    0
}

fn readable(at: *const u8, size: usize) -> bool {
    !at.is_null() && unsafe { IsBadReadPtr(at, size) } == 0
}

/// # Safety
/// Only the program's other threads can take the memory away after the check.
unsafe fn dword(at: *const u8) -> Option<u32> {
    readable(at, 4).then(|| unsafe { resources::read::<u32>(at) })
}

/// The format and the samples of a WAV image of at most `limit` bytes: its parts are walked where they are.
unsafe fn parse(image: *const u8, limit: usize) -> Option<([u8; 40], *const u8, usize)> {
    // SAFETY: every read is checked first
    unsafe {
        if dword(image)? != RIFF || dword(image.wrapping_add(8))? != WAVE {
            return None;
        }
        let end = limit.min((dword(image.wrapping_add(4))? as usize).saturating_add(8));
        let (mut at, mut format, mut samples) = (12usize, None, None);
        for _ in 0..PARTS {
            if format.is_some() && samples.is_some() {
                break;
            }
            let start = at.checked_add(8).filter(|&start| start <= end)?;
            let (name, size) = (dword(image.wrapping_add(at))?, dword(image.wrapping_add(at + 4))? as usize);
            let body = image.wrapping_add(start);
            let there = size.min(end - start);
            if name == FMT && there >= 16 {
                let mut copy = [0u8; 40];
                let length = there.min(copy.len());
                if !readable(body, length) {
                    return None;
                }
                core::ptr::copy_nonoverlapping(body, copy.as_mut_ptr(), length);
                format = Some(copy);
            } else if name == SAMPLES {
                samples = Some((body, there));
            }
            at = start.checked_add(size)?.checked_add(size & 1)?;
        }
        let ((body, length), format) = samples.zip(format)?;
        (length > 0 && length <= LONGEST && readable(body, length)).then_some((format, body, length))
    }
}

fn pages(size: usize) -> *mut u8 {
    // zeroed pages: every field of `Sound` is valid as zero
    unsafe { VirtualAlloc(0, size, 0x3000, 4) as *mut u8 }
}

fn free(memory: *mut u8) {
    unsafe { VirtualFree(memory as usize, 0, 0x8000) };
}

/// A sound with a copy of the format and the samples of a WAV image.
unsafe fn from_image(image: *const u8, limit: usize) -> Option<*mut Sound> {
    // SAFETY: `parse` checked that the samples are there; the allocation holds them after the sound
    unsafe {
        let (format, samples, length) = parse(image, limit)?;
        let memory = pages(DATA + length);
        if memory.is_null() {
            return None;
        }
        core::ptr::copy_nonoverlapping(samples, memory.add(DATA), length);
        let sound = memory.cast::<Sound>();
        (*sound).format = format;
        (*sound).length = length;
        Some(sound)
    }
}

unsafe fn from_file(name: *const u16) -> Option<*mut Sound> {
    // SAFETY: the program's string; reading only, existing files
    let file = unsafe { CreateFileW(name, 0x8000_0000, 1, 0, 3, 0, 0) };
    if file == -1 {
        return None;
    }
    let size = unsafe { GetFileSize(file, core::ptr::null_mut()) } as usize;
    let memory = if size <= LONGEST + AROUND { pages(size) } else { core::ptr::null_mut() };
    let mut sound = None;
    if !memory.is_null() {
        let mut got = 0u32;
        if unsafe { ReadFile(file, memory, size as u32, &mut got, 0) } != 0 {
            sound = unsafe { from_image(memory, got as usize) };
        }
        free(memory);
    }
    unsafe { CloseHandle(file as usize) };
    sound
}

/// A sound of what `name` stands for.
unsafe fn load(name: *const u16, module: usize, flags: u32) -> Option<*mut Sound> {
    // SAFETY: what the flags say `name` is
    unsafe {
        if flags & RESOURCE == RESOURCE {
            let kind = [b'W' as u16, b'A' as u16, b'V' as u16, b'E' as u16, 0];
            let (data, size) = resources::find_sized(module, kind.as_ptr() as usize, name as usize)?;
            from_image(data, size)
        } else if flags & MEMORY != 0 {
            from_image(name.cast(), usize::MAX)
        } else if flags & (ALIAS | APPLICATION) != 0 && flags & FILENAME == 0 {
            None
        } else {
            from_file(name)
        }
    }
}

/// Opens a device for a loaded sound and hands it the samples; the sound is freed if that fails.
unsafe fn start(sound: *mut Sound, looped: bool) -> bool {
    // SAFETY: the allocation holds the samples after the sound
    unsafe {
        let event = CreateEventW(0, 0, 0, 0);
        let mut device = 0;
        let format = (*sound).format.as_ptr();
        if event != 0 && waveOutOpen(&mut device, u32::MAX, format, event, 0, 0x5_0000) == 0 {
            (*sound).device = device;
            (*sound).event = event;
            (*sound).header.data = sound.cast::<u8>().add(DATA);
            (*sound).header.length = (*sound).length as u32;
            let header = &raw mut (*sound).header;
            waveOutPrepareHeader(device, header, HEADER);
            if looped {
                (*header).flags |= BEGIN_AND_END_LOOP;
                (*header).loops = u32::MAX;
            }
            if waveOutWrite(device, header, HEADER) == 0 {
                (*sound).playing.store(1, Ordering::Release);
                return true;
            }
            waveOutClose(device);
        }
        if event != 0 {
            CloseHandle(event);
        }
        free(sound.cast());
    }
    false
}

unsafe fn play(name: *const u16, module: usize, flags: u32) -> i32 {
    let stop_only = name.is_null() || flags & PURGE != 0;
    // SAFETY: what the program passed, read before the lock is taken
    let loaded = if stop_only { None } else { unsafe { load(name, module, flags) } };
    lock();
    if flags & NOSTOP != 0 && is_playing() {
        unlock();
        if let Some(sound) = loaded {
            free(sound.cast());
        }
        return 0;
    }
    // SAFETY: under the lock; only memory of this file is touched
    unsafe {
        stop_current();
        let looped = flags & (LOOP | ASYNC) == LOOP | ASYNC;
        let Some(sound) = loaded.filter(|&sound| start(sound, looped)) else {
            unlock();
            return stop_only as i32;
        };
        CURRENT.store(sound as usize, Ordering::Release);
        if flags & ASYNC == 0 {
            // another thread may stop a sound that is waited for here
            unlock();
            player(sound.cast());
            return 1;
        }
        let thread = CreateThread(0, 0, player, sound.cast(), 0, core::ptr::null_mut());
        if thread == 0 {
            (*sound).stop.store(1, Ordering::Release);
            player(sound.cast());
        } else {
            CloseHandle(thread);
        }
        unlock();
        (thread != 0) as i32
    }
}

/// The narrow name as UTF-16 (the code page is UTF-8); numbers of resources stay as they are.
unsafe fn play_narrow(name: *const u8, module: usize, flags: u32) -> i32 {
    let as_it_is = flags & RESOURCE != RESOURCE && flags & MEMORY != 0;
    if (name as usize) < 0x1_0000 || as_it_is || flags & PURGE != 0 {
        return unsafe { play(name.cast(), module, flags) };
    }
    let mut wide = [0u16; 1024];
    // SAFETY: the program's NUL terminated string into the buffer of that size
    if unsafe { MultiByteToWideChar(65001, 0, name, -1, wide.as_mut_ptr(), 1024) } <= 0 {
        return 0;
    }
    unsafe { play(wide.as_ptr(), module, flags) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn PlaySoundW(name: *const u16, module: usize, flags: u32) -> i32 {
    unsafe { play(name, module, flags) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn PlaySoundA(name: *const u8, module: usize, flags: u32) -> i32 {
    unsafe { play_narrow(name, module, flags) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn sndPlaySoundW(name: *const u16, flags: u32) -> i32 {
    unsafe { play(name, 0, flags & 0xFFFF) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn sndPlaySoundA(name: *const u8, flags: u32) -> i32 {
    unsafe { play_narrow(name, 0, flags & 0xFFFF) }
}
