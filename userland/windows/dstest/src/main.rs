//! A DirectSound program for 64 and 32 bit, without Rust's standard library (derptool builds it for the regress
//! group `sound`): what games do with `dsound.dll`, and what a hostile program passes to it. It prints a line for
//! each part and makes four sounds, parted by silence.
#![no_std]
#![no_main]
// the loops of memset and memcpy must not become calls of themselves
#![no_builtins]

mod com;
#[path = "../../dsound/src/mem.rs"]
mod mem;
mod sounds;

use com::*;
use core::ptr::null;

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    // SAFETY: ends the test
    unsafe { ExitProcess(3) }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn start() -> ! {
    // SAFETY: the calls of a Windows program with its own buffers
    unsafe {
        run();
        ExitProcess(0)
    }
}

unsafe fn run() {
    // SAFETY: as `start`
    unsafe {
        let mut found = 0u32;
        DirectSoundEnumerateA(enumerated, &mut found as *mut u32 as usize);
        report("enumerate", found == 1);
        let mut device = null_mut();
        if DirectSoundCreate8(null(), &mut device, 0) != 0 {
            report("no device", true);
            return;
        }
        report("create", device.set_cooperative_level(0x1_0000, 2) == 0);
        report("primary buffer", sounds::primary(device));
        report("bad arguments are refused", sounds::refused(device));
        report("lock in two parts", sounds::locks(device));
        report("a sound played once", sounds::once(device));
        report("a looped sound", sounds::looped(device));
        report("another rate", sounds::faster(device));
        report("half the volume", sounds::quieter(device));
        let mut mm = [0u32; 4];
        report("no joystick", joyGetNumDevs() == 0 && joyGetPos(0, mm.as_mut_ptr()) == 165);
        let (mut caps, mut time) = ([0; 2], [0; 3]);
        let timer = timeGetDevCaps(&mut caps, 8) == 0 && caps[0] == 1 && timeGetSystemTime(&mut time, 12) == 0;
        report("timer", timer && time[0] == 1);
        report("library by path", paths());
        // left playing without a sound: the program ends with the mixer thread at work
        report("released", sounds::left_playing(device) && device.release() == 0);
        let mut again = com::null_mut();
        let reopened = DirectSoundCreate8(null(), &mut again, 0) == 0 && sounds::left_playing(again);
        report("opened again", reopened);
    }
}

/// A path with no file loads nothing; the installed Windows' path loads DerpOS's, once.
unsafe fn paths() -> bool {
    // SAFETY: names that end in zero
    unsafe {
        let nowhere = LoadLibraryA(c"C:\\nowhere\\dsound.dll".as_ptr().cast());
        let installed = LoadLibraryA(c"C:\\Windows\\System32\\dsound.dll".as_ptr().cast());
        nowhere == 0 && installed != 0 && installed == LoadLibraryA(c"dsound.dll".as_ptr().cast())
    }
}

unsafe extern "system" fn enumerated(guid: *const u8, name: *const u8, _module: *const u8, context: usize) -> i32 {
    // SAFETY: the text of the callback and the count of `run`
    unsafe {
        if guid.is_null() && name.read() == b'P' {
            *(context as *mut u32) += 1;
        }
    }
    1
}

/// Writes "ds: <what> ok" or "ds: <what> FAIL".
fn report(what: &str, good: bool) {
    print("ds: ");
    print(what);
    print(if good { " ok\n" } else { " FAIL\n" });
}

fn print(text: &str) {
    let mut written = 0;
    // SAFETY: standard output and a text of that length
    unsafe { WriteFile(GetStdHandle(-11i32 as u32), text.as_ptr(), text.len() as u32, &mut written, 0) };
}
