//! WINMM for 32 bit programs (as `table.rs`): the millisecond timer and the joysticks, of which there are none. Wave
//! output is not offered to them: its structures differ; `dsound.dll` is their way to the sound card.

use super::table::{Function, f};

pub(super) const WINMM: &[Function] = &[
    f("timeGetTime", 0, 0),
    f("timeBeginPeriod", 1, 0),
    f("timeEndPeriod", 1, 0),
    f("timeGetDevCaps", 2, 0b01),
    f("timeGetSystemTime", 2, 0b01),
    f("joyGetNumDevs", 0, 0),
    f("joyGetPos", 2, 0b10),
    f("joyGetPosEx", 2, 0b10),
    f("joyGetDevCapsA", 3, 0b010),
    f("joyGetDevCapsW", 3, 0b010),
    f("joySetCapture", 4, 0),
    f("joyReleaseCapture", 1, 0),
];
