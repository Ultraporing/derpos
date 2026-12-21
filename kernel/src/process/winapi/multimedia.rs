//! winmm (#34): the millisecond timer, and the sound, MIDI, mixer and joystick functions. DerpOS has no sound card
//! driver for programs and no joystick, so these report "no device" with the codes of Windows; a program that can
//! live without sound (SDL falls back to its dummy driver) starts.

use super::*;

const MMSYSERR_BADDEVICEID: u64 = 2;
const MMSYSERR_INVALHANDLE: u64 = 5;
const MMSYSERR_NODRIVER: u64 = 6;
const MMSYSERR_INVALPARAM: u64 = 11;
const TIMERR_NOCANDO: u64 = 97;
/// JOYERR_PARMS: the answer for any joystick number when none is there.
const JOYERR_PARMS: u64 = 165;
const MCIERR_INVALID_DEVICE_NAME: u64 = 263;
/// The wave mapper (WAVE_MAPPER) and the MIDI mapper are device number -1.
const MAPPER: u64 = 0xFFFF_FFFF;

/// Milliseconds since start, the same clock as `GetTickCount`.
fn milliseconds() -> u64 {
    cpu::ticks() * 1000 / cpu::TIMER_HZ
}

impl Process {
    /// `waveOutGetErrorText(code, buffer, size)`: a short text of the code, in narrow or wide characters.
    fn mm_error_text(&mut self, [code, buffer, size, _]: [u64; 4], wide: bool) -> u64 {
        let size = size & 0xFFFF_FFFF;
        let text = alloc::format!("Multimedia error {}", code & 0xFFFF_FFFF);
        if size == 0 || buffer == 0 {
            return MMSYSERR_INVALPARAM;
        }
        if wide {
            return if self.put_wide(buffer, size, &text) < size { 0 } else { MMSYSERR_INVALPARAM };
        }
        let n = (text.len() as u64).min(size - 1);
        let mut bytes = text.as_bytes()[..n as usize].to_vec();
        bytes.push(0);
        if self.copy_in(buffer, &bytes, true, false).is_err() { MMSYSERR_INVALPARAM } else { 0 }
    }
}

pub(super) fn call(p: &mut Process, _rsp: u64, name: &str, a: [u64; 4]) -> Done {
    let result = match name {
        "timeGetTime" => milliseconds() & 0xFFFF_FFFF,
        // a period of 0 is no period; the timer here ticks finer than the finest asked for
        "timeBeginPeriod" | "timeEndPeriod" => {
            if a[0] as u32 == 0 {
                TIMERR_NOCANDO
            } else {
                0
            }
        }
        // TIMECAPS: the smallest and the largest period
        "timeGetDevCaps" => {
            if a[1] < 8 || a[0] == 0 || !p.accessible(a[0], 8, true) {
                TIMERR_NOCANDO
            } else {
                let mut caps = [0u8; 8];
                caps[0..4].copy_from_slice(&1u32.to_le_bytes());
                caps[4..8].copy_from_slice(&1_000_000u32.to_le_bytes());
                let _ = p.copy_in(a[0], &caps, true, false);
                0
            }
        }
        // MMTIME: a type of 1 (TIME_MS) and the milliseconds
        "timeGetSystemTime" => {
            if a[1] >= 12 && p.accessible(a[0], 12, true) {
                p.store_dword(a[0], 1);
                p.store_dword(a[0] + 4, milliseconds() as u32);
            }
            0
        }
        "waveOutGetNumDevs" | "waveInGetNumDevs" | "midiOutGetNumDevs" | "midiInGetNumDevs" | "mixerGetNumDevs"
        | "joyGetNumDevs" => 0,
        // opening: the number of a device that is not there; the mapper has no driver
        "waveOutOpen" | "waveInOpen" | "midiOutOpen" | "midiInOpen" | "mixerOpen" => {
            if name != "mixerOpen" && a[1] & 0xFFFF_FFFF == MAPPER {
                MMSYSERR_NODRIVER
            } else {
                // the handle comes back as none
                p.store_qword(a[0], 0);
                MMSYSERR_BADDEVICEID
            }
        }
        "waveOutGetDevCapsW" | "waveOutGetDevCapsA" | "waveInGetDevCapsW" | "waveInGetDevCapsA"
        | "midiOutGetDevCapsW" | "mixerGetDevCapsW" | "waveOutSetVolume" | "waveOutGetVolume" => MMSYSERR_BADDEVICEID,
        "waveOutClose"
        | "waveOutWrite"
        | "waveOutReset"
        | "waveOutPause"
        | "waveOutRestart"
        | "waveOutPrepareHeader"
        | "waveOutUnprepareHeader"
        | "waveOutGetPosition"
        | "waveOutMessage"
        | "waveInClose"
        | "waveInStart"
        | "waveInStop"
        | "waveInReset"
        | "waveInPrepareHeader"
        | "waveInUnprepareHeader"
        | "waveInAddBuffer"
        | "waveInMessage"
        | "midiOutClose"
        | "midiInClose"
        | "mixerClose"
        | "mixerGetLineInfoW"
        | "mixerGetLineControlsW"
        | "mixerGetControlDetailsW"
        | "mixerSetControlDetails" => MMSYSERR_INVALHANDLE,
        "waveOutGetErrorTextW" => p.mm_error_text(a, true),
        "waveOutGetErrorTextA" => p.mm_error_text(a, false),
        // PlaySound(NULL, ...) only stops what plays, which succeeds; a sound cannot be played
        "PlaySoundW" | "PlaySoundA" | "sndPlaySoundW" | "sndPlaySoundA" => (a[0] == 0) as u64,
        "mciSendStringW" | "mciSendStringA" => MCIERR_INVALID_DEVICE_NAME,
        "mciGetErrorStringW" => 0,
        "joyGetPos" | "joyGetPosEx" | "joyReleaseCapture" | "joySetCapture" => JOYERR_PARMS,
        "joyGetDevCapsW" | "joyGetDevCapsA" => MMSYSERR_NODRIVER,
        _ => return Done::Next,
    };
    Done::Return(result)
}
