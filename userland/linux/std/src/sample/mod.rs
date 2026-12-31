//! `hello-std sample`: `perf_event_open` with its mapped ring buffer as a profiler uses it, events of a whole CPU,
//! and the `arch_prctl` questions about shadow stacks and guests. Every line says `true` on Linux too (where root
//! may open whole CPUs: `hello-std sample wide`).

mod events;
mod ring;

use std::ffi::{c_int, c_long};

unsafe extern "C" {
    pub fn syscall(number: c_long, ...) -> c_long;
}

pub fn say(name: &str, good: bool) {
    println!("sample: {name} {good}");
}

/// The raw call: the result, or minus the error number.
pub fn result(value: c_long) -> i64 {
    match value {
        -1 => -i64::from(std::io::Error::last_os_error().raw_os_error().unwrap_or(0)),
        v => v,
    }
}

pub fn close(descriptor: i64) {
    // SAFETY: closing takes no memory
    unsafe { syscall(3, descriptor) };
}

fn arch_prctl(code: u64, value: u64) -> i64 {
    // SAFETY: where `value` is a pointer the callers pass one of their own
    result(unsafe { syscall(158, code, value) })
}

fn processor_state() {
    let mut word = u64::MAX;
    let at = &raw mut word as u64;
    say("cpuid stays on", arch_prctl(0x1011, 0) == 1 && arch_prctl(0x1012, 0) == -19);
    // a kernel built without user shadow stacks knows none of the calls
    let status = arch_prctl(0x5005, at);
    let none = status == -22;
    say("no shadow stack is on", none || status == 0 && word == 0);
    let enable = [arch_prctl(0x5001, 1), arch_prctl(0x5001, 3), arch_prctl(0x5001, 0x80)];
    say("a shadow stack cannot be switched on", enable == if none { [-22; 3] } else { [-95, -22, -22] });
    let locks = [arch_prctl(0x5003, 1), arch_prctl(0x5001, 1), arch_prctl(0x5004, 1)];
    say("locked stays locked", locks == if none { [-22; 3] } else { [0, -1, -22] });
    let (mut own, mut guest) = (0u64, 0u64);
    let asked = arch_prctl(0x1022, &raw mut own as u64) == 0 && arch_prctl(0x1024, &raw mut guest as u64) == 0;
    say("guest permission", asked && guest & 3 == own & 3);
    say("only tile data is asked for", arch_prctl(0x1025, 2) == -95 && arch_prctl(0x1025, 64) == -22);
    say("kernel address refused", arch_prctl(0x1024, 0xFFFF_8000_0000_0000) == -14);
}

pub fn run(wide: bool) {
    events::run(wide);
    processor_state();
    println!("sample: done");
}

pub fn pid() -> u32 {
    // SAFETY: takes nothing
    unsafe { syscall(39) as u32 }
}

pub fn poll(descriptor: i64, timeout: c_int) -> bool {
    #[repr(C)]
    struct Poll {
        descriptor: i32,
        events: i16,
        returned: i16,
    }
    let mut list = Poll { descriptor: descriptor as i32, events: 1, returned: 0 };
    // SAFETY: one entry of our own
    let ready = unsafe { syscall(7, &mut list as *mut Poll, 1usize, timeout as c_long) };
    ready == 1 && list.returned & 1 != 0
}
