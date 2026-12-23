//! Menus, the system's controls, a `MessageBox` with an icon and dialogs; the same code runs on Windows.

use std::sync::atomic::{AtomicU32, Ordering};

type Proc = unsafe extern "system" fn(isize, u32, usize, isize) -> isize;

#[repr(C)]
struct WndClass {
    size: u32,
    style: u32,
    wndproc: Proc,
    class_extra: i32,
    window_extra: i32,
    instance: isize,
    icon: isize,
    cursor: isize,
    background: isize,
    menu: *const u16,
    class: *const u16,
    small: isize,
}

#[repr(C)]
struct Msg {
    hwnd: isize,
    message: u32,
    wparam: usize,
    lparam: isize,
    time: u32,
    pt: [i32; 2],
}

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn RegisterClassExW(class: *const WndClass) -> u16;
    fn CreateWindowExW(
        ex: u32,
        class: *const u16,
        title: *const u16,
        style: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        parent: isize,
        menu: isize,
        instance: isize,
        param: *const u8,
    ) -> isize;
    fn ShowWindow(window: isize, show: i32) -> i32;
    fn DestroyWindow(window: isize) -> i32;
    fn GetMessageW(msg: *mut Msg, window: isize, min: u32, max: u32) -> i32;
    fn TranslateMessage(msg: *const Msg) -> i32;
    fn DispatchMessageW(msg: *const Msg) -> isize;
    fn DefWindowProcW(window: isize, message: u32, wparam: usize, lparam: isize) -> isize;
    fn PostQuitMessage(code: i32);
    fn InvalidateRect(window: isize, rect: *const i32, erase: i32) -> i32;
    fn ValidateRect(window: isize, rect: *const i32) -> i32;
    fn SetTimer(window: isize, id: usize, milliseconds: u32, function: usize) -> usize;
    fn MessageBoxW(owner: isize, text: *const u16, caption: *const u16, kind: u32) -> i32;
    fn SendMessageW(window: isize, message: u32, wparam: usize, lparam: isize) -> isize;
    fn IsDlgButtonChecked(window: isize, id: i32) -> u32;
    fn CheckDlgButton(window: isize, id: i32, check: u32) -> i32;
    fn CreateMenu() -> isize;
    fn CreatePopupMenu() -> isize;
    fn AppendMenuW(menu: isize, flags: u32, id: usize, text: *const u16) -> i32;
    fn InsertMenuW(menu: isize, before: u32, flags: u32, id: usize, text: *const u16) -> i32;
    fn GetMenuItemCount(menu: isize) -> i32;
    fn IsWindow(window: isize) -> i32;
    fn CheckMenuItem(menu: isize, id: u32, check: u32) -> u32;
    fn GetSubMenu(menu: isize, position: i32) -> isize;
    fn LoadMenuW(instance: isize, name: usize) -> isize;
    fn TrackPopupMenu(menu: isize, flags: u32, x: i32, y: i32, reserved: i32, window: isize, rect: usize) -> i32;
    fn ClientToScreen(window: isize, point: *mut [i32; 2]) -> i32;
    fn IsIconic(window: isize) -> i32;
    fn DialogBoxParamW(instance: isize, name: usize, parent: isize, procedure: Proc, param: isize) -> isize;
    fn EndDialog(dialog: isize, result: isize) -> i32;
    fn SetDlgItemTextW(dialog: isize, id: i32, text: *const u16) -> i32;
    fn GetDlgItemTextW(dialog: isize, id: i32, text: *mut u16, max: i32) -> u32;
    fn SetDlgItemInt(dialog: isize, id: i32, value: u32, signed: i32) -> i32;
    fn GetDlgItemInt(dialog: isize, id: i32, translated: *mut i32, signed: i32) -> u32;
}

static TICKS: AtomicU32 = AtomicU32::new(0);
static SOUND: AtomicU32 = AtomicU32::new(0);
static BAR: AtomicU32 = AtomicU32::new(0);

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

unsafe extern "system" fn dialog(window: isize, message: u32, wparam: usize, _lparam: isize) -> isize {
    unsafe {
        match message {
            0x110 => {
                SetDlgItemTextW(window, 10, wide("derp").as_ptr());
                CheckDlgButton(window, 11, 1);
                SetDlgItemInt(window, 12, -42i32 as u32, 1);
                1
            }
            0x111 if wparam & 0xFFFF == 1 => {
                let mut text = [0u16; 64];
                let length = GetDlgItemTextW(window, 10, text.as_mut_ptr(), 64) as usize;
                let mut fine = 0;
                let number = GetDlgItemInt(window, 12, &mut fine, 1) as i32;
                println!(
                    "menus: dialog ok {} fast {} number {number} {fine}",
                    String::from_utf16_lossy(&text[..length]),
                    IsDlgButtonChecked(window, 11)
                );
                EndDialog(window, 7);
                1
            }
            0x111 if wparam & 0xFFFF == 2 => {
                EndDialog(window, 3);
                1
            }
            _ => 0,
        }
    }
}

unsafe fn list_choice(list: isize) {
    unsafe {
        let at = SendMessageW(list, 0x188, 0, 0);
        let mut text = [0u16; 64];
        let length = SendMessageW(list, 0x189, at as usize, text.as_mut_ptr() as isize).max(0) as usize;
        println!("menus: list {at} {}", String::from_utf16_lossy(&text[..length.min(63)]));
    }
}

unsafe fn command(window: isize, wparam: usize, lparam: isize) {
    unsafe {
        let id = wparam & 0xFFFF;
        match id {
            102 => {
                let checked = SOUND.fetch_xor(1, Ordering::Relaxed) == 0;
                let before = CheckMenuItem(BAR.load(Ordering::Relaxed) as isize, 102, if checked { 8 } else { 0 });
                println!("menus: sound checked {checked} before {before}");
            }
            103 => {
                let before = TICKS.load(Ordering::Relaxed);
                let text = wide("The window behind goes on counting");
                let answer = MessageBoxW(window, text.as_ptr(), wide("A warning").as_ptr(), 0x30);
                let went_on = TICKS.load(Ordering::Relaxed) > before + 3;
                println!("menus: box answered {answer}, served while waiting {went_on}");
            }
            109 => {
                DestroyWindow(window);
            }
            201 | 202 => {
                let checked = (IsDlgButtonChecked(window, 201), IsDlgButtonChecked(window, 202));
                println!("menus: radios {checked:?}");
            }
            301 if wparam >> 16 == 1 => list_choice(lparam),
            _ => println!("menus: command {id}"),
        }
    }
}

unsafe extern "system" fn procedure(window: isize, message: u32, wparam: usize, lparam: isize) -> isize {
    unsafe {
        match message {
            0x113 => {
                TICKS.fetch_add(1, Ordering::Relaxed);
                InvalidateRect(window, std::ptr::null(), 0);
                0
            }
            0x000F => {
                ValidateRect(window, std::ptr::null());
                0
            }
            0x111 => {
                command(window, wparam, lparam);
                0
            }
            0x005 => {
                let (w, h) = (lparam & 0xFFFF, lparam >> 16 & 0xFFFF);
                println!("menus: size kind {wparam} {w}x{h} iconic {}", IsIconic(window));
                0
            }
            0x0205 => {
                let mut at = [(lparam & 0xFFFF) as i32, (lparam >> 16) as i32];
                ClientToScreen(window, &mut at);
                let menu = GetSubMenu(LoadMenuW(0, 5), 0);
                // TPM_RETURNCMD
                let chosen = TrackPopupMenu(menu, 0x100, at[0], at[1], 0, window, 0);
                println!("menus: popup chose {chosen}");
                0
            }
            0x0102 => {
                match char::from_u32(wparam as u32).unwrap_or('?') {
                    'm' => {
                        ShowWindow(window, 6);
                    }
                    'd' => {
                        let result = DialogBoxParamW(0, 6, window, dialog, 0);
                        println!("menus: dialog answered {result}");
                    }
                    'x' => {
                        DestroyWindow(window);
                    }
                    _ => {}
                }
                0
            }
            0x0002 => {
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(window, message, wparam, lparam),
        }
    }
}

unsafe fn menu_bar() -> isize {
    unsafe {
        let (bar, game, level) = (CreateMenu(), CreatePopupMenu(), CreatePopupMenu());
        AppendMenuW(level, 0, 111, wide("Easy").as_ptr());
        AppendMenuW(level, 0, 112, wide("Hard").as_ptr());
        AppendMenuW(game, 0, 101, wide("&New").as_ptr());
        AppendMenuW(game, 0, 102, wide("Sound").as_ptr());
        AppendMenuW(game, 0x800, 0, std::ptr::null());
        AppendMenuW(game, 0x10, level as usize, wide("Level").as_ptr());
        AppendMenuW(game, 0, 109, wide("Exit").as_ptr());
        AppendMenuW(bar, 0x10, game as usize, wide("Game").as_ptr());
        AppendMenuW(bar, 0, 103, wide("Help").as_ptr());
        bar
    }
}

/// An item inserted before a command of a submenu goes into the submenu; the window of a thread ends with it.
unsafe fn checks(class: &[u16]) {
    unsafe {
        let (bar, sub) = (CreateMenu(), CreatePopupMenu());
        AppendMenuW(sub, 0, 900, wide("last").as_ptr());
        AppendMenuW(bar, 0x10, sub as usize, wide("sub").as_ptr());
        InsertMenuW(bar, 900, 0, 901, wide("first").as_ptr());
        println!("menus: inserted {} {}", GetMenuItemCount(bar), GetMenuItemCount(sub));
        let address = class.as_ptr() as usize;
        let thread = std::thread::spawn(move || {
            let class = address as *const u16;
            let none = std::ptr::null();
            let window = CreateWindowExW(0, class, none, 0x10CF_0000, 500, 100, 100, 80, 0, 0, 0, std::ptr::null());
            (window, IsWindow(window))
        });
        let (window, before) = thread.join().unwrap_or((0, 0));
        println!("menus: thread window {before} {}", IsWindow(window));
    }
}

unsafe fn controls(window: isize) {
    unsafe {
        let child = |class: &str, text: &str, style: u32, [x, y, w, h]: [i32; 4], id: isize| {
            let (class, text) = (wide(class), wide(text));
            let style = style | 0x5000_0000;
            CreateWindowExW(0, class.as_ptr(), text.as_ptr(), style, x, y, w, h, window, id, 0, std::ptr::null())
        };
        child("button", "Colour", 7, [10, 40, 110, 80], 200);
        child("button", "Red", 0x2_0009, [20, 60, 90, 18], 201);
        child("button", "Green", 9, [20, 85, 90, 18], 202);
        let list = child("listbox", "", 0x2_0000, [140, 40, 120, 68], 301);
        for fruit in ["apple", "pear", "plum"] {
            SendMessageW(list, 0x180, 0, wide(fruit).as_ptr() as isize);
        }
    }
}

pub fn run() {
    unsafe {
        let class = wide("DerpMenus");
        let description = WndClass {
            size: std::mem::size_of::<WndClass>() as u32,
            style: 0,
            wndproc: procedure,
            class_extra: 0,
            window_extra: 0,
            instance: 0,
            icon: 0,
            cursor: 0,
            background: 16,
            menu: std::ptr::null(),
            class: class.as_ptr(),
            small: 0,
        };
        RegisterClassExW(&description);
        checks(&class);
        let bar = menu_bar();
        BAR.store(bar as u32, Ordering::Relaxed);
        let title = wide("Menus and controls");
        let window = CreateWindowExW(
            0,
            class.as_ptr(),
            title.as_ptr(),
            0x10CF_0000,
            100,
            100,
            416,
            279,
            0,
            bar,
            0,
            std::ptr::null(),
        );
        if window == 0 {
            println!("menus: no window");
            return;
        }
        controls(window);
        SetTimer(window, 1, 100, 0);
        ShowWindow(window, 1);
        let mut msg: Msg = std::mem::zeroed();
        while GetMessageW(&mut msg, 0, 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        println!("menus: end");
    }
}
