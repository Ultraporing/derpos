//! Combo box, progress bar and status bar, the dialog's default button and a `MENUEX` menu; the same code runs on
//! Windows.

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

#[link(name = "comctl32", kind = "raw-dylib")]
unsafe extern "system" {
    fn InitCommonControlsEx(classes: *const [u32; 2]) -> i32;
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
    fn SendMessageW(window: isize, message: u32, wparam: usize, lparam: isize) -> isize;
    fn SendDlgItemMessageW(window: isize, id: i32, message: u32, wparam: usize, lparam: isize) -> isize;
    fn GetDlgItem(window: isize, id: i32) -> isize;
    fn GetDlgItemTextW(window: isize, id: i32, text: *mut u16, max: i32) -> u32;
    fn GetMenuItemCount(menu: isize) -> i32;
    fn GetSubMenu(menu: isize, position: i32) -> isize;
    fn GetMenuItemID(menu: isize, position: i32) -> u32;
    fn GetMenuState(menu: isize, id: u32, flags: u32) -> u32;
    fn LoadMenuIndirectW(template: *const u32) -> isize;
    fn DialogBoxIndirectParamW(
        instance: isize,
        template: *const u32,
        parent: isize,
        procedure: Proc,
        param: isize,
    ) -> isize;
    fn EndDialog(dialog: isize, result: isize) -> i32;
    fn EnableWindow(window: isize, enable: i32) -> i32;
    fn SetWindowTextW(window: isize, text: *const u16) -> i32;
}

const CB_ADDSTRING: u32 = 0x143;
const CB_GETCOUNT: u32 = 0x146;
const CB_GETCURSEL: u32 = 0x147;
const CB_GETLBTEXT: u32 = 0x148;
const CB_INSERTSTRING: u32 = 0x14A;
const CB_SETCURSEL: u32 = 0x14E;
const CB_GETDROPPEDSTATE: u32 = 0x157;
const CB_SHOWDROPDOWN: u32 = 0x14F;
const PBM_SETPOS: u32 = 0x402;
const PBM_DELTAPOS: u32 = 0x403;
const PBM_SETSTEP: u32 = 0x404;
const PBM_STEPIT: u32 = 0x405;
const PBM_SETRANGE32: u32 = 0x406;
const PBM_GETRANGE: u32 = 0x407;
const PBM_GETPOS: u32 = 0x408;
const SB_SETPARTS: u32 = 0x404;
const SB_SETTEXTW: u32 = 0x40B;
const SB_GETTEXTW: u32 = 0x40D;
const DM_GETDEFID: u32 = 0x400;
const DM_SETDEFID: u32 = 0x401;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn narrow(text: &[u16]) -> String {
    let end = text.iter().position(|&c| c == 0).unwrap_or(text.len());
    String::from_utf16_lossy(&text[..end])
}

unsafe fn text_of(window: isize, id: i32) -> String {
    let mut text = [0u16; 64];
    unsafe { GetDlgItemTextW(window, id, text.as_mut_ptr(), 64) };
    narrow(&text)
}

unsafe fn add(window: isize, id: i32, message: u32, at: usize, text: &str) -> isize {
    unsafe { SendDlgItemMessageW(window, id, message, at, wide(text).as_ptr() as isize) }
}

/// The messages of the three controls, answered at once.
unsafe fn fill(window: isize) {
    unsafe {
        let send = |id, message, wparam, lparam| SendDlgItemMessageW(window, id, message, wparam, lparam);
        add(window, 1, CB_ADDSTRING, 0, "Red");
        add(window, 1, CB_ADDSTRING, 0, "Blue");
        add(window, 1, CB_INSERTSTRING, 1, "Green");
        send(1, CB_SETCURSEL, 0, 0);
        let mut text = [0u16; 16];
        send(1, CB_GETLBTEXT, 2, text.as_mut_ptr() as isize);
        println!(
            "common: combo {} {} {} {}",
            send(1, CB_GETCOUNT, 0, 0),
            send(1, CB_GETCURSEL, 0, 0),
            narrow(&text),
            text_of(window, 1)
        );
        send(2, PBM_SETRANGE32, 0, 40);
        send(2, PBM_SETSTEP, 15, 0);
        send(2, PBM_SETPOS, 100, 0);
        let clamped = send(2, PBM_GETPOS, 0, 0);
        send(2, PBM_SETPOS, 5, 0);
        send(2, PBM_DELTAPOS, 5, 0);
        println!("common: progress {clamped} {} {}", send(2, PBM_GETPOS, 0, 0), send(2, PBM_GETRANGE, 0, 0));
        let parts = [150i32, -1];
        send(3, SB_SETPARTS, 2, parts.as_ptr() as isize);
        add(window, 3, SB_SETTEXTW, 1, "second part");
        send(3, SB_GETTEXTW, 1, text.as_mut_ptr() as isize);
        println!("common: status {} / {}", text_of(window, 3), narrow(&text));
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
                let (id, code) = (wparam & 0xFFFF, wparam >> 16);
                match (id, code) {
                    (1, 1) => println!("common: chose {}", text_of(window, 1)),
                    (1, 7) => println!("common: dropped {}", SendDlgItemMessageW(window, 1, CB_GETDROPPEDSTATE, 0, 0)),
                    (1, 8) => println!("common: closed {}", SendDlgItemMessageW(window, 1, CB_GETDROPPEDSTATE, 0, 0)),
                    (4, 0) => {
                        SendDlgItemMessageW(window, 2, PBM_STEPIT, 0, 0);
                        let position = SendMessageW(GetDlgItem(window, 2), PBM_GETPOS, 0, 0);
                        add(window, 3, SB_SETTEXTW, 0, &format!("step {position}"));
                        println!("common: step {position}");
                    }
                    _ => println!("common: command {id} {code}"),
                }
                0
            }
            0x0201 => {
                println!("common: window click");
                0
            }
            0x0102 => {
                match char::from_u32(wparam as u32) {
                    Some('d') => dialog_box(window),
                    Some('m') => menu(),
                    Some('h') => hostile(window),
                    Some('q') => {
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

unsafe extern "system" fn dialog(window: isize, message: u32, wparam: usize, _lparam: isize) -> isize {
    unsafe {
        match message {
            0x110 => {
                add(window, 10, CB_ADDSTRING, 0, "One");
                add(window, 10, CB_ADDSTRING, 0, "Two");
                let before = SendMessageW(window, DM_GETDEFID, 0, 0);
                SendMessageW(window, DM_SETDEFID, 1, 0);
                let after = SendMessageW(window, DM_GETDEFID, 0, 0);
                println!("common: default {before:x} {after:x}");
                1
            }
            0x111 => {
                let (id, code) = (wparam & 0xFFFF, wparam >> 16);
                if id == 10 && code == 1 {
                    println!("common: dialog chose {}", text_of(window, 10));
                } else if (id == 1 || id == 7) && code == 0 {
                    EndDialog(window, id as isize);
                }
                1
            }
            _ => 0,
        }
    }
}

/// Messages of the wrong kind, a list opened by the program and closed by disabling, a range as a `PBRANGE`.
unsafe fn hostile(window: isize) {
    unsafe {
        let send = |id, message, wparam, lparam| SendDlgItemMessageW(window, id, message, wparam, lparam);
        // LB_RESETCONTENT is no message of a status bar or a combo box: their texts stay
        let refused = (send(3, 0x184, 0, 0), send(1, 0x184, 0, 0));
        SetWindowTextW(GetDlgItem(window, 3), wide("still here").as_ptr());
        println!("common: refused {} {} {} {}", refused.0, refused.1, send(1, CB_GETCOUNT, 0, 0), text_of(window, 3));
        let combo = GetDlgItem(window, 1);
        let dropped = || send(1, CB_GETDROPPEDSTATE, 0, 0);
        EnableWindow(combo, 0);
        send(1, CB_SHOWDROPDOWN, 1, 0);
        let disabled = dropped();
        EnableWindow(combo, 1);
        send(1, CB_SHOWDROPDOWN, 1, 0);
        let shown = dropped();
        EnableWindow(combo, 0);
        EnableWindow(combo, 1);
        println!("common: shown {disabled} {shown} {}", dropped());
        let mut range = [-1i32; 2];
        send(2, PBM_GETRANGE, 1, range.as_mut_ptr() as isize);
        println!("common: range {} {}", range[0], range[1]);
    }
}

/// A dialog template: a combo box and two buttons, the second one the default.
unsafe fn dialog_box(owner: isize) {
    let mut t: Vec<u16> = Vec::new();
    let dword = |t: &mut Vec<u16>, v: u32| t.extend([v as u16, (v >> 16) as u16]);
    dword(&mut t, 0x90C8_0000);
    dword(&mut t, 0);
    t.extend([3, 0, 0, 110, 60, 0, 0]);
    t.extend(wide("Default button"));
    // style, place, id, class atom, caption
    let items: [(u32, [u16; 4], u16, u16, &str); 3] = [
        (0x5001_0003, [5, 5, 80, 60], 10, 0x85, ""),
        (0x5001_0000, [5, 40, 40, 14], 1, 0x80, "OK"),
        (0x5001_0001, [55, 40, 40, 14], 7, 0x80, "Go"),
    ];
    for (style, place, id, atom, caption) in items {
        if t.len() % 2 != 0 {
            t.push(0);
        }
        dword(&mut t, style);
        dword(&mut t, 0);
        t.extend(place);
        t.extend([id, 0xFFFF, atom]);
        t.extend(wide(caption));
        t.push(0);
    }
    let template = dwords(&t);
    let answer = unsafe { DialogBoxIndirectParamW(0, template.as_ptr(), owner, dialog, 0) };
    println!("common: dialog answered {answer}");
}

fn dwords(words: &[u16]) -> Vec<u32> {
    words.chunks(2).map(|c| u32::from(c[0]) | u32::from(*c.get(1).unwrap_or(&0)) << 16).collect()
}

/// A `MENUEX` template: File (New, a separator, a greyed Print) and a checked Help.
unsafe fn menu() {
    let mut t: Vec<u16> = vec![1, 4, 0, 0];
    let mut item = |kind: u32, state: u32, id: u32, flags: u16, text: &str| {
        for v in [kind, state, id] {
            t.extend([v as u16, (v >> 16) as u16]);
        }
        t.push(flags);
        t.extend(wide(text));
        if t.len() % 2 != 0 {
            t.push(0);
        }
        if flags & 1 != 0 {
            t.extend([0, 0]);
        }
    };
    item(0, 0, 0, 0x01, "&File");
    item(0, 0, 201, 0, "&New");
    item(0x800, 0, 0, 0, "");
    item(0, 3, 202, 0x80, "&Print");
    item(0, 8, 203, 0x80, "&Help");
    let template = dwords(&t);
    unsafe {
        let bar = LoadMenuIndirectW(template.as_ptr());
        let file = GetSubMenu(bar, 0);
        println!(
            "common: menuex {} {} {} {} {} {}",
            GetMenuItemCount(bar),
            GetMenuItemCount(file),
            GetMenuItemID(file, 0),
            GetMenuState(file, 1, 0x400) & 0x800,
            GetMenuState(file, 202, 0) & 3 != 0,
            GetMenuState(bar, 203, 0) & 8
        );
    }
}

pub fn run() {
    unsafe {
        // ICC_BAR_CLASSES and ICC_PROGRESS_CLASS
        println!("common: init {}", InitCommonControlsEx(&[8, 0x24]) != 0);
        let class = wide("DerpCommon");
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
        let none = std::ptr::null();
        let title = wide("Common controls");
        let style = 0x10CF_0000;
        let window = CreateWindowExW(0, class.as_ptr(), title.as_ptr(), style, 300, 150, 400, 300, 0, 0, 0, none);
        if window == 0 {
            println!("common: no window");
            return;
        }
        // class, caption, style, place, id
        let controls: [(&str, &str, u32, [i32; 4], isize); 4] = [
            ("COMBOBOX", "", 0x5001_0003, [10, 10, 150, 120], 1),
            ("msctls_progress32", "", 0x5000_0000, [10, 150, 200, 18], 2),
            ("msctls_statusbar32", "ready", 0x5000_0000, [0, 0, 0, 0], 3),
            ("BUTTON", "Step", 0x5001_0000, [200, 10, 80, 24], 4),
        ];
        for (class, caption, style, [x, y, w, h], id) in controls {
            let (class, caption) = (wide(class), wide(caption));
            CreateWindowExW(0, class.as_ptr(), caption.as_ptr(), style, x, y, w, h, window, id, 0, none);
        }
        fill(window);
        ShowWindow(window, 1);
        let mut msg: Msg = std::mem::zeroed();
        while GetMessageW(&mut msg, 0, 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        println!("common: end");
    }
}
