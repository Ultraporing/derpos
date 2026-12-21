//! `hello-winstd sysui`: what an SDL2 class program asks of winmm, version, imm32, setupapi, hid and user32 (#34).
//! It prints only what does not depend on the machine's sound cards, joysticks, monitors or keyboard, so the output is
//! the same on Windows and on DerpOS.

use std::ffi::c_void;

#[repr(C)]
#[derive(Default)]
struct Point {
    x: i32,
    y: i32,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetLastError() -> u32;
    fn SetLastError(error: u32);
}

#[link(name = "winmm", kind = "raw-dylib")]
unsafe extern "system" {
    fn timeGetTime() -> u32;
    fn timeBeginPeriod(period: u32) -> u32;
    fn timeEndPeriod(period: u32) -> u32;
    fn timeGetDevCaps(caps: *mut [u32; 2], size: u32) -> u32;
    fn waveOutGetNumDevs() -> u32;
    fn waveOutOpen(
        handle: *mut usize,
        device: u32,
        format: *const c_void,
        callback: usize,
        data: usize,
        flags: u32,
    ) -> u32;
    fn waveOutClose(handle: usize) -> u32;
    fn PlaySoundW(name: *const u16, module: usize, flags: u32) -> i32;
    fn joyGetPosEx(device: u32, info: *mut [u32; 13]) -> u32;
    fn mixerClose(handle: usize) -> u32;
}

#[link(name = "version", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetFileVersionInfoSizeW(name: *const u16, handle: *mut u32) -> u32;
    fn VerQueryValueW(block: *const c_void, sub: *const u16, out: *mut *mut c_void, length: *mut u32) -> i32;
}

#[link(name = "imm32", kind = "raw-dylib")]
unsafe extern "system" {
    fn ImmGetContext(window: usize) -> usize;
}

#[link(name = "setupapi", kind = "raw-dylib")]
unsafe extern "system" {
    fn SetupDiDestroyDeviceInfoList(set: isize) -> i32;
}

#[link(name = "hid", kind = "raw-dylib")]
unsafe extern "system" {
    fn HidD_GetHidGuid(guid: *mut [u8; 16]);
}

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetCursorPos(point: *mut Point) -> i32;
    fn ScreenToClient(window: usize, point: *mut Point) -> i32;
    fn ShowCursor(show: i32) -> i32;
    fn GetAsyncKeyState(key: i32) -> i16;
    fn GetKeyState(key: i32) -> i16;
    fn GetKeyboardState(state: *mut [u8; 256]) -> i32;
    fn MapVirtualKeyW(code: u32, kind: u32) -> u32;
    fn GetSystemMetrics(index: i32) -> i32;
    fn EnumDisplaySettingsW(device: *const u16, mode: u32, devmode: *mut [u8; 220]) -> i32;
    fn EnumDisplayDevicesW(device: *const u16, index: u32, info: *mut [u8; 840], flags: u32) -> i32;
    fn MonitorFromWindow(window: usize, flags: u32) -> usize;
    fn MonitorFromPoint(point: Point, flags: u32) -> usize;
    fn GetMonitorInfoW(monitor: usize, info: *mut [u8; 40]) -> i32;
    fn AdjustWindowRect(rect: *mut Rect, style: u32, menu: i32) -> i32;
    fn LoadCursorW(instance: usize, name: usize) -> usize;
    fn GetDpiForSystem() -> u32;
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

pub fn run() {
    unsafe {
        // winmm: the timer, and what a program does when no sound or joystick is there
        let (before, begin, end) = (timeGetTime(), timeBeginPeriod(1), timeEndPeriod(1));
        println!("time: {begin} {end} {}", timeGetTime().wrapping_sub(before) < 1000);
        println!("period 0: {}", timeBeginPeriod(0));
        let mut caps = [0u32; 2];
        println!("devcaps: {} {} {}", timeGetDevCaps(&mut caps, 8), caps[0] >= 1, caps[1] >= caps[0]);
        println!("devcaps small: {}", timeGetDevCaps(&mut caps, 4));
        println!("wave devices: {}", waveOutGetNumDevs() < 1000);
        let mut handle = 0usize;
        // WAVEFORMATEX: PCM, 2 channels, 44100 Hz, 16 bits
        let mut format = [0u8; 18];
        format[0] = 1;
        format[2] = 2;
        format[4..8].copy_from_slice(&44100u32.to_le_bytes());
        format[8..12].copy_from_slice(&176_400u32.to_le_bytes());
        format[12] = 4;
        format[14] = 16;
        let opened = waveOutOpen(&mut handle, 9999, format.as_ptr().cast(), 0, 0, 0);
        println!("wave open: {opened} {}", handle == 0);
        println!("wave close: {}", waveOutClose(0));
        println!("mixer close: {}", mixerClose(0));
        println!("playsound stop: {}", PlaySoundW(std::ptr::null(), 0, 0));
        let mut joy = [0u32; 13];
        joy[0] = 52;
        joy[1] = 0xFF;
        println!("joystick: {} {}", joyGetPosEx(0, &mut joy), joyGetPosEx(15, &mut joy));
        println!("joystick bad: {}", joyGetPosEx(99, &mut joy));
        // version.dll
        let name = wide("no-such-folder\\no-such-file.dll");
        let mut ignored = 0u32;
        println!("version size: {}", GetFileVersionInfoSizeW(name.as_ptr(), &mut ignored));
        let mut found: *mut c_void = std::ptr::null_mut();
        let mut length = 0u32;
        let root = wide("\\");
        let block = [0u8; 64];
        println!("ver query: {}", VerQueryValueW(block.as_ptr().cast(), root.as_ptr(), &mut found, &mut length));
        // imm32, setupapi, hid
        println!("imm: {}", ImmGetContext(0));
        SetLastError(0);
        println!("setupapi: {} {}", SetupDiDestroyDeviceInfoList(-1), GetLastError());
        let mut guid = [0u8; 16];
        HidD_GetHidGuid(&mut guid);
        println!("hid guid: {guid:02x?}");
        // user32: pointer and keys
        let mut point = Point { x: -1, y: -1 };
        println!("cursor: {} {}", GetCursorPos(&mut point), point.x >= -32768);
        SetLastError(0);
        println!("screen to client: {} {}", ScreenToClient(0, &mut point), GetLastError());
        let shown = ShowCursor(1);
        println!("show cursor: {}", ShowCursor(0) == shown - 1);
        let _ = ShowCursor(0);
        let _ = ShowCursor(1);
        println!("undefined key: {} {}", GetAsyncKeyState(0xFF), GetKeyState(0xFF));
        let mut state = [1u8; 256];
        println!("keyboard state: {} {}", GetKeyboardState(&mut state), state[0xFF]);
        println!(
            "map virtual key: {:#x} {:#x} {:#x} {:#x} {:#x}",
            MapVirtualKeyW(0x41, 0),
            MapVirtualKeyW(0x1B, 0),
            MapVirtualKeyW(0x41, 2),
            MapVirtualKeyW(0x31, 2),
            MapVirtualKeyW(0x1E, 1)
        );
        // the screen
        println!("metrics: {} {}", GetSystemMetrics(0) > 0, GetSystemMetrics(1) > 0);
        let mut mode = [0u8; 220];
        mode[68] = 220;
        let result = EnumDisplaySettingsW(std::ptr::null(), 0xFFFF_FFFF, &mut mode);
        println!("display mode: {result} {} {} {}", u32_at(&mode, 168), u32_at(&mode, 172) > 0, u32_at(&mode, 176) > 0);
        let mut device = [0u8; 840];
        device[0..4].copy_from_slice(&840u32.to_le_bytes());
        let result = EnumDisplayDevicesW(std::ptr::null(), 0, &mut device, 0);
        println!("display device: {result} {}", device[4] == b'\\');
        let monitor = MonitorFromWindow(0, 1);
        println!("monitor: {} {}", monitor != 0, MonitorFromPoint(Point { x: 1, y: 1 }, 0) == monitor);
        let mut info = [0u8; 40];
        info[0] = 40;
        let result = GetMonitorInfoW(monitor, &mut info);
        println!("monitor info: {result} {} {} {}", u32_at(&info, 12) > 0, u32_at(&info, 16) > 0, u32_at(&info, 36));
        let mut rect = Rect { left: 100, top: 100, right: 740, bottom: 580 };
        let result = AdjustWindowRect(&mut rect, 0x00CF_0000, 0);
        println!("adjust: {result} {} {} {} {}", rect.left, rect.top, rect.right, rect.bottom);
        let mut popup = Rect { left: 0, top: 0, right: 640, bottom: 480 };
        AdjustWindowRect(&mut popup, 0x8000_0000, 0);
        println!("adjust popup: {} {} {} {}", popup.left, popup.top, popup.right, popup.bottom);
        println!("cursor handle: {}", LoadCursorW(0, 32512) != 0);
        println!("dpi: {}", GetDpiForSystem() >= 96);
    }
    println!("sysui: done");
}
