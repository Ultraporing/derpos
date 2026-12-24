//! The keyboard in menus and dialogs: accelerators, menu navigation, Tab, mnemonics and a disabled owner; the same
//! code runs on Windows.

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

#[repr(C)]
struct Accel {
    flags: u8,
    key: u16,
    command: u16,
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
    fn ValidateRect(window: isize, rect: *const i32) -> i32;
    fn MessageBoxW(owner: isize, text: *const u16, caption: *const u16, kind: u32) -> i32;
    fn IsWindowEnabled(window: isize) -> i32;
    fn EnableWindow(window: isize, enable: i32) -> i32;
    fn GetFocus() -> isize;
    fn GetWindowLongPtrW(window: isize, index: i32) -> isize;
    fn SetWindowLongPtrW(window: isize, index: i32, value: isize) -> isize;
    fn GetDlgCtrlID(window: isize) -> i32;
    fn GetDlgItem(window: isize, id: i32) -> isize;
    fn IsDlgButtonChecked(window: isize, id: i32) -> u32;
    fn GetDlgItemTextW(window: isize, id: i32, text: *mut u16, max: i32) -> u32;
    fn GetNextDlgTabItem(dialog: isize, control: isize, previous: i32) -> isize;
    fn CreateMenu() -> isize;
    fn CreatePopupMenu() -> isize;
    fn AppendMenuW(menu: isize, flags: u32, id: usize, text: *const u16) -> i32;
    fn EnableMenuItem(menu: isize, id: u32, flags: u32) -> u32;
    fn TrackPopupMenu(menu: isize, flags: u32, x: i32, y: i32, reserved: i32, window: isize, rect: usize) -> i32;
    fn CreateAcceleratorTableW(entries: *const Accel, count: i32) -> isize;
    fn LoadAcceleratorsW(instance: isize, name: usize) -> isize;
    fn DestroyAcceleratorTable(table: isize) -> i32;
    fn TranslateAcceleratorW(window: isize, table: isize, msg: *const Msg) -> i32;
    fn DialogBoxParamW(instance: isize, name: usize, parent: isize, procedure: Proc, param: isize) -> isize;
    fn EndDialog(dialog: isize, result: isize) -> i32;
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

unsafe fn state(dialog: isize) -> String {
    unsafe {
        let mut text = [0u16; 32];
        let length = GetDlgItemTextW(dialog, 10, text.as_mut_ptr(), 32) as usize;
        let checked = |id| IsDlgButtonChecked(dialog, id);
        let text = String::from_utf16_lossy(&text[..length.min(31)]);
        format!("text {text} fast {} radios {} {}", checked(11), checked(21), checked(22))
    }
}

unsafe extern "system" fn dialog(window: isize, message: u32, wparam: usize, lparam: isize) -> isize {
    unsafe {
        match message {
            0x110 => {
                let tab = GetDlgCtrlID(GetNextDlgTabItem(window, 0, 0));
                let back = GetDlgCtrlID(GetNextDlgTabItem(window, GetDlgItem(window, 10), 1));
                println!("keys: dialog open owner enabled {} tab {tab} {back}", IsWindowEnabled(lparam));
                // GWLP_HWNDPARENT: the owner cannot belong to its own dialog
                SetWindowLongPtrW(lparam, -8, window);
                println!("keys: circle refused {}", GetWindowLongPtrW(lparam, -8) == 0);
                1
            }
            0x111 => {
                let id = wparam & 0xFFFF;
                let focus = GetDlgCtrlID(GetFocus());
                println!("keys: dialog command {id} focus {focus} {}", state(window));
                if id == 1 || id == 2 {
                    EndDialog(window, id as isize);
                }
                1
            }
            _ => 0,
        }
    }
}

unsafe extern "system" fn procedure(window: isize, message: u32, wparam: usize, lparam: isize) -> isize {
    unsafe {
        match message {
            0x000F => {
                ValidateRect(window, std::ptr::null());
                0
            }
            0x111 => {
                println!("keys: command {} from {}", wparam & 0xFFFF, wparam >> 16);
                if wparam & 0xFFFF == 104 {
                    DestroyWindow(window);
                }
                0
            }
            0x0106 => {
                println!("keys: syschar {}", char::from_u32(wparam as u32).unwrap_or('?'));
                0
            }
            0x0102 => {
                command_key(window, char::from_u32(wparam as u32).unwrap_or('?'));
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

unsafe fn command_key(window: isize, key: char) {
    unsafe {
        match key {
            'd' => {
                let result = DialogBoxParamW(0, 8, window, dialog, window);
                println!("keys: dialog answered {result} owner enabled {}", IsWindowEnabled(window));
            }
            'q' => {
                let (text, caption) = (wide("Keep the changes?"), wide("A question"));
                let answer = MessageBoxW(window, text.as_ptr(), caption.as_ptr(), 0x23);
                println!("keys: box answered {answer} owner enabled {}", IsWindowEnabled(window));
            }
            'p' => {
                let menu = CreatePopupMenu();
                AppendMenuW(menu, 0, 201, wide("&Alpha").as_ptr());
                AppendMenuW(menu, 0, 202, wide("&Beta").as_ptr());
                let chosen = TrackPopupMenu(menu, 0x100, 600, 300, 0, window, 0);
                println!("keys: popup chose {chosen}");
            }
            'e' => {
                let before = (EnableWindow(window, 0), IsWindowEnabled(window));
                let after = (EnableWindow(window, 1), IsWindowEnabled(window));
                println!("keys: enable {} {} {} {}", before.0, before.1, after.0, after.1);
            }
            other => println!("keys: char {other}"),
        }
    }
}

/// File: New, Open, Recent (One, Two), a greyed Print, Exit; Help: About.
unsafe fn menu_bar() -> isize {
    unsafe {
        let (bar, file, recent, help) = (CreateMenu(), CreatePopupMenu(), CreatePopupMenu(), CreatePopupMenu());
        AppendMenuW(recent, 0, 111, wide("&One").as_ptr());
        AppendMenuW(recent, 0, 112, wide("&Two").as_ptr());
        AppendMenuW(file, 0, 101, wide("&New\tCtrl+N").as_ptr());
        AppendMenuW(file, 0, 102, wide("&Open\tCtrl+Shift+O").as_ptr());
        AppendMenuW(file, 0x10, recent as usize, wide("&Recent").as_ptr());
        AppendMenuW(file, 0, 105, wide("&Print\tF6").as_ptr());
        AppendMenuW(file, 0, 104, wide("E&xit").as_ptr());
        AppendMenuW(help, 0, 103, wide("&About").as_ptr());
        AppendMenuW(bar, 0x10, file as usize, wide("&File").as_ptr());
        AppendMenuW(bar, 0x10, help as usize, wide("&Help").as_ptr());
        EnableMenuItem(bar, 105, 1);
        bar
    }
}

pub fn run() {
    unsafe {
        let class = wide("DerpKeys");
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
        // FVIRTKEY with FSHIFT 4 and FCONTROL 8
        let entries = [
            Accel { flags: 9, key: b'N' as u16, command: 101 },
            Accel { flags: 13, key: b'O' as u16, command: 102 },
            Accel { flags: 1, key: 0x74, command: 106 },
            Accel { flags: 1, key: 0x75, command: 105 },
            Accel { flags: 9, key: b'H' as u16, command: 108 },
        ];
        let table = CreateAcceleratorTableW(entries.as_ptr(), entries.len() as i32);
        let loaded = LoadAcceleratorsW(0, 7);
        println!("keys: tables {} {} {}", table != 0, loaded != 0, LoadAcceleratorsW(0, 7) == loaded);
        let title = wide("Keyboard");
        let none = std::ptr::null();
        let style = 0x10CF_0000;
        let window =
            CreateWindowExW(0, class.as_ptr(), title.as_ptr(), style, 560, 120, 400, 260, 0, menu_bar(), 0, none);
        if window == 0 {
            println!("keys: no window");
            return;
        }
        ShowWindow(window, 1);
        let mut msg: Msg = std::mem::zeroed();
        while GetMessageW(&mut msg, 0, 0, 0) > 0 {
            if TranslateAcceleratorW(window, table, &msg) == 0 && TranslateAcceleratorW(window, loaded, &msg) == 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        println!("keys: end {} {}", DestroyAcceleratorTable(table), DestroyAcceleratorTable(table));
    }
}
