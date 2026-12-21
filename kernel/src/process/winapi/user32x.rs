//! user32 and gdi32 beyond windows and drawing (#34), for SDL2 class programs: the pointer and the keys, the screen and
//! its one monitor, display modes, DPI, cursor and icon handles, window frame sizes. Where the desktop knows the
//! answer (the pointer in the window, the keys held) it is given; the screen is one monitor of 1280 by 800 whose
//! mode cannot be changed. A window lies at the screen's origin as far as programs can see (`GetWindowRect`), so
//! client and screen coordinates are the same.

use super::*;
use crate::gui::native;

const SCREEN: (i32, i32) = (1280, 800);
const TASKBAR: i32 = 30;
const MONITOR: u64 = 0x1_0001;
const KEYBOARD_LAYOUT: u64 = 0x0409_0409;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_INVALID_WINDOW: u32 = 1400;
const ERROR_INVALID_MONITOR: u32 = 1461;
const DEVMODE_W: usize = 220;
const DEVMODE_A: usize = 156;
const DISPLAY_DEVICE_W: u64 = 840;
const ENUM_CURRENT: u64 = 0xFFFF_FFFF;
const ENUM_REGISTRY: u64 = 0xFFFF_FFFE;
/// DM_BITSPERPEL, DM_PELSWIDTH, DM_PELSHEIGHT, DM_DISPLAYFREQUENCY
const MODE_FIELDS: u32 = 0x4_0000 | 0x8_0000 | 0x10_0000 | 0x40_0000;
const DISP_CHANGE_BADMODE: u64 = (-2i32) as u32 as u64;

/// The keys of the main block by virtual key code and scan code (set 1): letters, digits and the common keys.
const SCAN: &[(u8, u8)] = &[
    (0x1B, 0x01),
    (0x08, 0x0E),
    (0x09, 0x0F),
    (0x0D, 0x1C),
    (0x10, 0x2A),
    (0x11, 0x1D),
    (0x12, 0x38),
    (0x20, 0x39),
    (0x25, 0x4B),
    (0x26, 0x48),
    (0x27, 0x4D),
    (0x28, 0x50),
    (0x30, 0x0B),
    (0x31, 0x02),
    (0x32, 0x03),
    (0x33, 0x04),
    (0x34, 0x05),
    (0x35, 0x06),
    (0x36, 0x07),
    (0x37, 0x08),
    (0x38, 0x09),
    (0x39, 0x0A),
    (0x70, 0x3B),
    (0x71, 0x3C),
    (0x72, 0x3D),
    (0x73, 0x3E),
    (0x74, 0x3F),
    (0x75, 0x40),
    (0x76, 0x41),
    (0x77, 0x42),
    (0x78, 0x43),
    (0x79, 0x44),
    (0x7A, 0x57),
    (0x7B, 0x58),
];
const LETTER_ROWS: [(&[u8], u8); 3] = [(b"QWERTYUIOP", 0x10), (b"ASDFGHJKL", 0x1E), (b"ZXCVBNM", 0x2C)];

fn scan_of(vk: u32) -> u32 {
    if let Some(&(_, scan)) = SCAN.iter().find(|k| k.0 as u32 == vk) {
        return scan as u32;
    }
    for (row, first) in LETTER_ROWS {
        if let Some(at) = row.iter().position(|&c| c as u32 == vk) {
            return first as u32 + at as u32;
        }
    }
    0
}

fn vk_of_scan(scan: u32) -> u32 {
    if let Some(&(vk, _)) = SCAN.iter().find(|k| k.1 as u32 == scan) {
        return vk as u32;
    }
    for (row, first) in LETTER_ROWS {
        if (first as u32..first as u32 + row.len() as u32).contains(&scan) {
            return row[(scan - first as u32) as usize] as u32;
        }
    }
    0
}

/// What the desktop knows of the key: the left and right modifiers are the generic ones.
fn held(vk: u32) -> bool {
    let generic = match vk {
        0xA0 | 0xA1 => 0x10,
        0xA2 | 0xA3 => 0x11,
        0xA4 | 0xA5 => 0x12,
        other => other,
    };
    vk < 256 && crate::gui::native_keys::is_held(generic)
}

fn metric(index: u32) -> u64 {
    let (width, height) = SCREEN;
    let value = match index {
        0 | 16 | 78 => width,
        1 | 79 => height,
        17 => height - TASKBAR,
        2 | 3 | 20 | 21 => 17,
        4 | 51 => 23,
        5 | 6 | 45 | 46 => 1,
        7 | 8 => 3,
        9 | 10 => 17,
        11 | 12 | 13 | 14 => 32,
        15 => 20,
        19 | 81 | 80 => 1,
        28 | 34 => 136,
        29 | 35 => 39,
        30 | 52 => 36,
        31 | 53 => 22,
        32 | 33 => 4,
        36 | 37 => 4,
        43 => 3,
        49 | 50 => 16,
        _ => 0,
    };
    value as u64
}

/// The pointer of the program: where it was last seen in a window of the process.
fn pointer(p: &Process) -> (i32, i32) {
    let mut at = (0, 0);
    native::of_process(p.id as u32, |w| {
        if !w.hidden {
            at = w.cursor;
        }
    });
    at
}

fn rect_words(p: &mut Process, address: u64, words: &[i32]) -> bool {
    let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    p.accessible(address, bytes.len() as u64, true) && p.copy_in(address, &bytes, true, false).is_ok()
}

impl Process {
    fn point_of(&mut self, address: u64) -> Option<(i32, i32)> {
        self.accessible(address, 8, true).then(|| (self.peek32(address) as i32, self.peek32(address + 4) as i32))
    }

    /// Fills the `DEVMODE` of the one display mode; `wide` picks the layout (UTF-16 or ANSI names).
    fn fill_mode(&mut self, address: u64, wide: bool) -> bool {
        let size = if wide { DEVMODE_W } else { DEVMODE_A };
        if !self.accessible(address, size as u64, true) {
            return false;
        }
        let mut mode = alloc::vec![0u8; size];
        let at =
            |mode: &mut [u8], offset: usize, bytes: &[u8]| mode[offset..offset + bytes.len()].copy_from_slice(bytes);
        let name = b"\\\\.\\DISPLAY1";
        // dmSize, dmFields, then bits, width, height and frequency
        let (size_at, fields_at, bits_at) = if wide { (68, 72, 168) } else { (36, 40, 104) };
        for (i, &c) in name.iter().enumerate() {
            if wide {
                at(&mut mode, i * 2, &(c as u16).to_le_bytes());
            } else {
                mode[i] = c;
            }
        }
        at(&mut mode, size_at, &(size as u16).to_le_bytes());
        at(&mut mode, fields_at, &MODE_FIELDS.to_le_bytes());
        at(&mut mode, bits_at, &32u32.to_le_bytes());
        at(&mut mode, bits_at + 4, &(SCREEN.0 as u32).to_le_bytes());
        at(&mut mode, bits_at + 8, &(SCREEN.1 as u32).to_le_bytes());
        at(&mut mode, bits_at + 16, &60u32.to_le_bytes());
        self.copy_in(address, &mode, true, false).is_ok()
    }

    /// `EnumDisplaySettings(device, mode, devmode)`: the one mode is number 0 and the current one.
    fn enum_settings(&mut self, [device, mode, out, _]: [u64; 4], wide: bool, narrow_name: bool) -> u64 {
        if device != 0 {
            let name = if narrow_name { self.path(device) } else { self.wide(device, 64) };
            if !name.is_some_and(|n| n.eq_ignore_ascii_case("\\\\.\\DISPLAY1")) {
                return 0;
            }
        }
        let mode = mode & 0xFFFF_FFFF;
        if !(mode == 0 || mode == ENUM_CURRENT || mode == ENUM_REGISTRY) {
            return 0;
        }
        self.fill_mode(out, wide) as u64
    }

    /// `ChangeDisplaySettings`: the display stays as it is; asking for what it is already is allowed.
    fn change_settings(&mut self, mode: u64) -> u64 {
        if mode == 0 || !self.accessible(mode, DEVMODE_W as u64, false) {
            return if mode == 0 { 0 } else { DISP_CHANGE_BADMODE };
        }
        let fields = self.peek32(mode + 72);
        let same = (fields & 0x4_0000 == 0 || self.peek32(mode + 168) == 32)
            && (fields & 0x8_0000 == 0 || self.peek32(mode + 172) == SCREEN.0 as u32)
            && (fields & 0x10_0000 == 0 || self.peek32(mode + 176) == SCREEN.1 as u32);
        if same { 0 } else { DISP_CHANGE_BADMODE }
    }

    fn monitor_info(&mut self, [monitor, info, _, _]: [u64; 4], wide: bool) -> bool {
        if monitor != MONITOR {
            self.win_error = ERROR_INVALID_MONITOR;
            return false;
        }
        let size = self.peek32(info);
        // MONITORINFO is 40 bytes, MONITORINFOEX has the device name (32 characters) after it
        let extended = size == if wide { 104 } else { 72 };
        if (size != 40 && !extended) || !self.accessible(info, size as u64, true) {
            self.win_error = ERROR_INVALID_PARAMETER;
            return false;
        }
        let words = [0, 0, SCREEN.0, SCREEN.1, 0, 0, SCREEN.0, SCREEN.1 - TASKBAR, 1];
        if !rect_words(self, info + 4, &words) {
            return false;
        }
        if extended {
            let name = "\\\\.\\DISPLAY1";
            if wide {
                self.put_wide(info + 40, 32, name);
            } else {
                let mut bytes = name.as_bytes().to_vec();
                bytes.push(0);
                let _ = self.copy_in(info + 40, &bytes, true, false);
            }
        }
        true
    }

    fn display_device(&mut self, [device, index, out, _]: [u64; 4]) -> bool {
        if device != 0 || index & 0xFFFF_FFFF != 0 || !self.accessible(out, DISPLAY_DEVICE_W, true) {
            return false;
        }
        if self.peek32(out) as u64 != DISPLAY_DEVICE_W {
            self.win_error = ERROR_INVALID_PARAMETER;
            return false;
        }
        let _ = self.copy_in(out + 4, &[0u8; 836], true, false);
        self.put_wide(out + 4, 32, "\\\\.\\DISPLAY1");
        self.put_wide(out + 68, 128, "DerpOS display");
        self.store_dword(out + 324, 1 | 4); // attached to the desktop, the primary device
        true
    }

    fn system_parameter(&mut self, action: u64, value: u64, out: u64) -> bool {
        let number = |p: &mut Process, n: u32| {
            p.accessible(out, 4, true) && {
                p.store_dword(out, n);
                true
            }
        };
        match action as u32 {
            0x30 => rect_words(self, out, &[0, 0, SCREEN.0, SCREEN.1 - TASKBAR]), // SPI_GETWORKAREA
            0x10 => number(self, 0),                                              // SPI_GETSCREENSAVEACTIVE
            0x11 => true,                                                         // SPI_SETSCREENSAVEACTIVE
            0xA => number(self, 31),                                              // SPI_GETKEYBOARDSPEED
            0x16 => number(self, 1),                                              // SPI_GETKEYBOARDDELAY
            0x68 => number(self, 3),                                              // SPI_GETWHEELSCROLLLINES
            0x70 => number(self, 10),                                             // SPI_GETMOUSESPEED
            _ => {
                let _ = value;
                self.win_error = ERROR_INVALID_PARAMETER;
                false
            }
        }
    }

    /// `AdjustWindowRect(rect, style, menu)`: grows the client rectangle by what the frame and the title add.
    fn adjust_rect(&mut self, rect: u64, style: u32, menu: bool) -> bool {
        if !self.accessible(rect, 16, true) {
            return false;
        }
        let (border, caption) = if style & 0x40000 != 0 && style & 0xC0_0000 == 0xC0_0000 {
            (8, 23) // a sizing frame
        } else if style & 0xC0_0000 == 0xC0_0000 {
            (3, 23)
        } else if style & 0x80_0000 != 0 {
            (1, 0)
        } else {
            (0, 0)
        };
        let top = border + if caption != 0 { caption } else { 0 } + if menu { 20 } else { 0 };
        let mut words = [0i32; 4];
        for (i, w) in words.iter_mut().enumerate() {
            *w = self.peek32(rect + i as u64 * 4) as i32;
        }
        let grown = [
            words[0].wrapping_sub(border),
            words[1].wrapping_sub(top),
            words[2].wrapping_add(border),
            words[3].wrapping_add(border),
        ];
        rect_words(self, rect, &grown)
    }

    fn key_name(&mut self, key: u64, buffer: u64, size: u64) -> u64 {
        let vk = vk_of_scan(((key >> 16) & 0xFF) as u32);
        let text = match vk {
            0x1B => "Esc",
            0x08 => "Backspace",
            0x09 => "Tab",
            0x0D => "Enter",
            0x10 => "Shift",
            0x11 => "Ctrl",
            0x12 => "Alt",
            0x20 => "Space",
            0x25 => "Left",
            0x26 => "Up",
            0x27 => "Right",
            0x28 => "Down",
            0x30..=0x39 | 0x41..=0x5A => {
                let c = alloc::format!("{}", char::from(vk as u8));
                return self.put_wide_result(buffer, size, &c);
            }
            0x70..=0x7B => {
                let f = alloc::format!("F{}", vk - 0x6F);
                return self.put_wide_result(buffer, size, &f);
            }
            _ => return 0,
        };
        self.put_wide_result(buffer, size, text)
    }

    /// Writes text and gives its length, 0 if it does not fit (the answer of the Win32 name functions).
    fn put_wide_result(&mut self, buffer: u64, size: u64, text: &str) -> u64 {
        let size = (size as i32).max(0) as u64;
        let written = self.put_wide(buffer, size, text);
        if written < size { written } else { 0 }
    }
}

pub(super) fn call(p: &mut Process, rsp: u64, name: &str, a: [u64; 4]) -> Done {
    let none = Done::Return(0);
    match name {
        "GetCursorPos" => {
            let (x, y) = pointer(p);
            Done::Return(rect_words(p, a[0], &[x, y]) as u64)
        }
        "SetCursorPos" => {
            let at = (native::near(a[0] as i32), native::near(a[1] as i32));
            native::of_process(p.id as u32, |w| w.cursor = at);
            Done::Return(1)
        }
        "ClientToScreen" | "ScreenToClient" => {
            // the window lies at the origin of the screen: the point is the same in both
            if window_of(p, a[0]).is_none() {
                p.win_error = ERROR_INVALID_WINDOW;
                return none;
            }
            Done::Return(p.point_of(a[1]).is_some() as u64)
        }
        "ShowCursor" => {
            let step = if a[0] as u32 != 0 { 1 } else { -1 };
            p.winx.cursor_count = p.winx.cursor_count.saturating_add(step).clamp(-1_000_000, 1_000_000);
            Done::Return(p.winx.cursor_count as u32 as u64)
        }
        "GetCursor" | "SetCursor" => Done::Return(1),
        "LoadCursorW" | "LoadCursorA" | "LoadIconW" | "LoadIconA" | "LoadImageW" | "LoadImageA" | "CreateCursor"
        | "CreateIconIndirect" | "CopyIcon" => Done::Return(1),
        "DestroyCursor" | "DestroyIcon" => Done::Return(1),
        "GetKeyState" | "GetAsyncKeyState" => Done::Return(if held(a[0] as u32) { 0x8000 } else { 0 }),
        "GetKeyboardState" => {
            if !p.accessible(a[0], 256, true) {
                return none;
            }
            let state: Vec<u8> = (0..256u32).map(|vk| if held(vk) { 0x80 } else { 0 }).collect();
            let _ = p.copy_in(a[0], &state, true, false);
            Done::Return(1)
        }
        "MapVirtualKeyW" | "MapVirtualKeyA" | "MapVirtualKeyExW" => {
            let code = a[0] as u32;
            Done::Return(match a[1] as u32 {
                0 => scan_of(code) as u64,
                1 | 3 => vk_of_scan(code) as u64,
                2 => match code {
                    0x41..=0x5A | 0x30..=0x39 | 0x20 => code as u64,
                    _ => 0,
                },
                _ => 0,
            })
        }
        "GetKeyNameTextW" => Done::Return(p.key_name(a[0], a[1], a[2])),
        "GetKeyboardLayout" => Done::Return(KEYBOARD_LAYOUT),
        "GetKeyboardLayoutNameW" => Done::Return((p.put_wide(a[0], 9, "00000409") == 8) as u64),
        "GetKeyboardType" => Done::Return(match a[0] as u32 {
            0 => 4,
            2 => 12,
            _ => 0,
        }),
        "GetForegroundWindow" => {
            let mut first = 0u32;
            native::of_process(p.id as u32, |w| {
                if !w.hidden && first == 0 {
                    first = w.id;
                }
            });
            Done::Return(if first == 0 { 0 } else { WND_BASE + first as u64 })
        }
        "GetCaretBlinkTime" => Done::Return(530),
        "GetDoubleClickTime" => Done::Return(500),
        "SwapMouseButton" => none,
        "GetSystemMetrics" => Done::Return(metric(a[0] as u32)),
        "GetSystemMetricsForDpi" => Done::Return(metric(a[0] as u32)),
        "GetDeviceCaps" => Done::Return(match a[1] as u32 {
            8 => SCREEN.0 as u64,
            10 => SCREEN.1 as u64,
            12 => 32,
            14 => 1,
            24 => u32::MAX as u64,
            88 | 90 => 96,
            116 => 60,
            _ => 0,
        }),
        "AdjustWindowRect" => Done::Return(p.adjust_rect(a[0], a[1] as u32, a[2] as u32 != 0) as u64),
        "AdjustWindowRectEx" => Done::Return(p.adjust_rect(a[0], a[1] as u32, a[2] as u32 != 0) as u64),
        "EnumDisplaySettingsW" | "EnumDisplaySettingsExW" => Done::Return(p.enum_settings(a, true, false)),
        "EnumDisplaySettingsA" => Done::Return(p.enum_settings(a, false, true)),
        "ChangeDisplaySettingsW" => Done::Return(p.change_settings(a[0])),
        "ChangeDisplaySettingsExW" => Done::Return(p.change_settings(a[1])),
        "EnumDisplayDevicesW" => Done::Return(p.display_device(a) as u64),
        "MonitorFromWindow" => Done::Return(if window_of(p, a[0]).is_some() || a[1] as u32 != 0 { MONITOR } else { 0 }),
        "MonitorFromPoint" => {
            let (x, y) = (a[0] as i32, (a[0] >> 32) as i32);
            let inside = (0..SCREEN.0).contains(&x) && (0..SCREEN.1).contains(&y);
            Done::Return(if inside || a[1] as u32 != 0 { MONITOR } else { 0 })
        }
        "MonitorFromRect" => {
            let mut words = [0i32; 4];
            if p.accessible(a[0], 16, false) {
                for (i, w) in words.iter_mut().enumerate() {
                    *w = p.peek32(a[0] + i as u64 * 4) as i32;
                }
            }
            let inside = words[0] < SCREEN.0 && words[2] > 0 && words[1] < SCREEN.1 && words[3] > 0;
            Done::Return(if inside || a[1] as u32 != 0 { MONITOR } else { 0 })
        }
        "GetMonitorInfoW" => Done::Return(p.monitor_info(a, true) as u64),
        "GetMonitorInfoA" => Done::Return(p.monitor_info(a, false) as u64),
        // EnumDisplayMonitors(context, clip, function, data): the one monitor goes to the function
        "EnumDisplayMonitors" => {
            if a[2] == 0 {
                p.win_error = ERROR_INVALID_PARAMETER;
                return none;
            }
            if p.winx.monitor_rect == 0 {
                p.winx.monitor_rect = p.heap_alloc(16);
            }
            let rect = p.winx.monitor_rect;
            if rect == 0 || !rect_words(p, rect, &[0, 0, SCREEN.0, SCREEN.1]) {
                return none;
            }
            p.call_chain(rsp, &[(a[2], [MONITOR, a[0], rect, a[3]])], Some(1))
        }
        "SetProcessDPIAware" | "SetProcessDpiAwarenessContext" | "IsProcessDPIAware" => Done::Return(1),
        "SetProcessDpiAwareness" => none,
        "GetDpiForSystem" => Done::Return(96),
        "GetDpiForWindow" => Done::Return(if window_of(p, a[0]).is_some() { 96 } else { 0 }),
        "GetDpiForMonitor" => {
            if a[0] != MONITOR || !p.accessible(a[2], 4, true) || !p.accessible(a[3], 4, true) {
                return Done::Return(0x8007_0057); // E_INVALIDARG
            }
            p.store_dword(a[2], 96);
            p.store_dword(a[3], 96);
            none
        }
        // RegisterRawInputDevices is in window.rs; no other device is a raw input device here
        "GetRawInputDeviceList" => {
            if !p.accessible(a[1], 4, true) {
                p.win_error = ERROR_INVALID_PARAMETER;
                return Done::Return(u32::MAX as u64);
            }
            p.store_dword(a[1], 0);
            none
        }
        "GetRawInputDeviceInfoW" => {
            p.win_error = ERROR_INVALID_PARAMETER;
            Done::Return(u32::MAX as u64)
        }
        "SystemParametersInfoW" | "SystemParametersInfoA" => Done::Return(p.system_parameter(a[0], a[1], a[2]) as u64),
        _ => Done::Next,
    }
}
