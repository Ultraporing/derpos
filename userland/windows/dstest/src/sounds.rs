//! The parts of the test. Samples are square waves, so that the recording tells pitch, length and loudness.

use crate::com::*;
use core::ptr::{null, null_mut as nothing};

const PRIMARY: u32 = 1;
const CONTROLS: u32 = 0xE0; // frequency, pan, volume
const INVALIDPARAM: u32 = 0x8007_0057;
const BADFORMAT: u32 = 0x8878_0064;
const UNAVAILABLE: u32 = 0x8878_001E;
const RATE: u32 = 22050;

/// `WAVEFORMATEX` as nine words: PCM at 22050 Hz.
fn format(channels: u16, bits: u16) -> [u16; 9] {
    let block = channels * (bits / 8);
    let average = RATE * block as u32;
    [1, channels, RATE as u16, 0, average as u16, (average >> 16) as u16, block, bits, 0]
}

unsafe fn create(device: Device, flags: u32, bytes: u32, format: *const u16) -> (u32, Buffer) {
    let size = size_of::<Description>() as u32;
    let description = Description { size, flags, bytes, reserved: 0, format, algorithm: [0; 4] };
    let mut buffer = crate::com::null_mut();
    // SAFETY: a whole description
    let result = unsafe { device.create_sound_buffer(&description, &mut buffer, 0) };
    (result, buffer)
}

/// A buffer of `frames` frames of a square wave with `half` frames to each half; 16 bit mono or 8 bit stereo.
unsafe fn tone(device: Device, bits: u16, frames: u32, half: u32) -> Option<Buffer> {
    let format = format(if bits == 8 { 2 } else { 1 }, bits);
    // SAFETY: the buffer just made, locked as a whole
    unsafe {
        let (result, buffer) = create(device, CONTROLS, frames * 2, format.as_ptr());
        let (mut data, mut length, mut rest, mut none) = (nothing(), 0, nothing(), 0);
        if result != 0 || buffer.lock(0, 0, &mut data, &mut length, &mut rest, &mut none, 2) != 0 {
            return None;
        }
        for n in 0..frames {
            let high = n.checked_div(half).unwrap_or(0) % 2 == 0;
            let at = data.add(n as usize * 2);
            if bits == 8 {
                let sample = if high { 128 + 48 } else { 128 - 48 };
                at.write(sample);
                at.add(1).write(sample);
            } else {
                (at as *mut i16).write(if high { 12000 } else { -12000 });
            }
        }
        (buffer.unlock(data, length, null(), 0) == 0 && length == frames * 2).then_some(buffer)
    }
}

unsafe fn status(buffer: Buffer) -> u32 {
    let mut status = 99;
    // SAFETY: a place for it
    unsafe { buffer.get_status(&mut status) };
    status
}

unsafe fn position(buffer: Buffer) -> u32 {
    let mut play = u32::MAX;
    // SAFETY: the write cursor is not asked for
    unsafe { buffer.get_current_position(&mut play, nothing()) };
    play
}

/// Waits until the buffer stops, at most five seconds; false if its play cursor ever went back or left it.
unsafe fn run_out(buffer: Buffer, bytes: u32) -> bool {
    let (mut last, mut steps) = (0, 0);
    // SAFETY: a live buffer
    unsafe {
        let mut written = 0;
        for _ in 0..500 {
            let now = position(buffer);
            let mut write = u32::MAX;
            buffer.get_current_position(nothing(), &mut write);
            // the write cursor never goes back to the start while the sound plays
            if status(buffer) != 0 {
                if write >= bytes || write < written {
                    return false;
                }
                written = write;
            }
            if status(buffer) == 0 {
                Sleep(200);
                return steps >= 3 && position(buffer) == 0;
            }
            if now >= bytes || (now < last && now != 0) {
                return false;
            }
            steps += (now > last) as u32;
            last = now;
            Sleep(20);
        }
    }
    false
}

pub unsafe fn primary(device: Device) -> bool {
    // SAFETY: calls as a game makes them
    unsafe {
        let (result, buffer) = create(device, PRIMARY, 0, null());
        let format = format(2, 16);
        let (with_size, _) = create(device, PRIMARY, 64, format.as_ptr());
        result == 0
            && with_size == INVALIDPARAM
            && buffer.set_volume(0) == UNAVAILABLE
            && buffer.play(0, 0, 1) == 0
            && status(buffer) == 5
            && buffer.release() == 0
    }
}

pub unsafe fn refused(device: Device) -> bool {
    // SAFETY: what is passed wrongly is null or out of range, which the DLL has to find
    unsafe {
        let good = format(1, 16);
        let mut six = good;
        six[1] = 6;
        let formats = create(device, 0, 64, six.as_ptr()).0 == BADFORMAT;
        let sizes = create(device, 0, 0, good.as_ptr()).0 == INVALIDPARAM
            && create(device, 0, u32::MAX, good.as_ptr()).0 == INVALIDPARAM
            && create(device, 0, 64, null()).0 == INVALIDPARAM;
        let nulls = device.create_sound_buffer(null(), &mut crate::com::null_mut(), 0) == INVALIDPARAM
            && device.duplicate(crate::com::null_mut(), &mut crate::com::null_mut()) != 0;
        let (result, plain) = create(device, 0, 64, good.as_ptr());
        let (mut data, mut length, mut rest, mut more) = (nothing(), 0, nothing(), 0);
        let ranges = plain.lock(64, 4, &mut data, &mut length, &mut rest, &mut more, 0) == INVALIDPARAM
            && plain.lock(0, 65, &mut data, &mut length, &mut rest, &mut more, 0) == INVALIDPARAM
            && plain.lock(0, 4, nothing(), &mut length, &mut rest, &mut more, 0) == INVALIDPARAM
            && plain.set_current_position(64) == INVALIDPARAM
            && plain.unlock(null(), 4, null(), 0) == INVALIDPARAM;
        let controls = plain.set_volume(-100) == UNAVAILABLE && plain.set_frequency(8000) == UNAVAILABLE;
        let mut other = crate::com::null_mut();
        let unknown = plain.query_interface(&[1, 2, 3, 4], &mut other) == 0x8000_4002;
        // IDirectSoundBuffer8
        let eight = [0x6825_A449, 0x4D82_7524, 0xE350_0F92, 0x1EAB_B36A];
        let same = plain.query_interface(&eight, &mut other) == 0 && other == plain && other.release() == 1;
        formats && sizes && nulls && result == 0 && ranges && controls && unknown && same && forged() && {
            plain.release() == 0
        }
    }
}

/// The kernel's own call under the DLL takes no address that is not the program's. Not there on Windows.
unsafe fn forged() -> bool {
    type Write = unsafe extern "system" fn(usize, u32) -> u32;
    // SAFETY: the address of the function of that name, and calls it must refuse
    unsafe {
        let found = GetProcAddress(GetModuleHandleA(c"kernel32".as_ptr().cast()), c"DerpAudioWrite".as_ptr().cast());
        if found.is_null() {
            return true;
        }
        let write = core::mem::transmute::<*const core::ffi::c_void, Write>(found);
        write(8, 100) == 0 && write(0x7FFF_F000, u32::MAX) == 0 && write(usize::MAX - 7, 4096) == 0
    }
}

pub unsafe fn locks(device: Device) -> bool {
    // SAFETY: calls as a game makes them
    unsafe {
        let format = format(1, 16);
        let (result, buffer) = create(device, 0, 1000, format.as_ptr());
        let (mut first, mut length, mut second, mut more) = (nothing(), 0, nothing(), 0);
        let locked = buffer.lock(800, 500, &mut first, &mut length, &mut second, &mut more, 0) == 0;
        let parts = length == 200 && more == 300 && second.wrapping_add(800) == first;
        let mut copy = crate::com::null_mut();
        let duplicated = device.duplicate(buffer, &mut copy) == 0;
        let (mut shared, mut all, mut none, mut zero) = (nothing(), 0, nothing(), 0);
        // the copy has the same samples, also when the first is gone
        let released = buffer.release() == 0;
        let again = copy.lock(0, 0, &mut shared, &mut all, &mut none, &mut zero, 2) == 0;
        result == 0 && locked && parts && duplicated && released && again && shared == second && copy.release() == 0
    }
}

/// 1000 Hz (11 frames a half) for 0.4 s.
pub unsafe fn once(device: Device) -> bool {
    // SAFETY: calls as a game makes them
    unsafe {
        let Some(buffer) = tone(device, 16, RATE * 2 / 5, 11) else { return false };
        let started = buffer.play(0, 0, 0) == 0 && status(buffer) == 1;
        started && run_out(buffer, RATE * 4 / 5) && buffer.release() == 0
    }
}

/// 500 Hz from a buffer of 0.1 s, for half a second.
pub unsafe fn looped(device: Device) -> bool {
    // SAFETY: calls as a game makes them
    unsafe {
        let bytes = RATE / 5;
        let Some(buffer) = tone(device, 16, bytes / 2, 22) else { return false };
        let started = buffer.play(0, 0, 1) == 0;
        let (mut last, mut wraps, mut inside) = (0, 0, true);
        for _ in 0..25 {
            Sleep(20);
            let now = position(buffer);
            inside &= now < bytes;
            wraps += (now < last) as u32;
            last = now;
        }
        let playing = status(buffer) == 5;
        let stopped = buffer.stop() == 0 && status(buffer) == 0;
        let kept = position(buffer);
        Sleep(200);
        let stays = position(buffer) == kept && kept < bytes;
        let moved = buffer.set_current_position(100) == 0 && position(buffer) == 100;
        started && inside && wraps >= 2 && playing && stopped && stays && moved && buffer.release() == 0
    }
}

/// The 1000 Hz sound at twice the rate: 2000 Hz for 0.2 s.
pub unsafe fn faster(device: Device) -> bool {
    // SAFETY: calls as a game makes them
    unsafe {
        let Some(buffer) = tone(device, 16, RATE * 2 / 5, 11) else { return false };
        let set = buffer.set_frequency(RATE * 2) == 0 && buffer.set_frequency(5) == INVALIDPARAM;
        set && buffer.play(0, 0, 0) == 0 && run_out(buffer, RATE * 4 / 5) && buffer.release() == 0
    }
}

/// 1500 Hz in 8 bit stereo (7 frames a half) for 0.3 s at half the amplitude.
pub unsafe fn quieter(device: Device) -> bool {
    // SAFETY: calls as a game makes them
    unsafe {
        let Some(buffer) = tone(device, 8, RATE * 3 / 10, 7) else { return false };
        let set = buffer.set_volume(-602) == 0 && buffer.set_volume(1) == INVALIDPARAM;
        set && buffer.play(0, 0, 0) == 0 && run_out(buffer, RATE * 3 / 5) && buffer.release() == 0
    }
}

pub unsafe fn left_playing(device: Device) -> bool {
    // SAFETY: calls as a game makes them
    unsafe {
        let Some(buffer) = tone(device, 16, 1000, 11) else { return false };
        buffer.set_volume(-10_000) == 0 && buffer.play(0, 0, 1) == 0
    }
}
