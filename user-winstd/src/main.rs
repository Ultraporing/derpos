//! A Windows program with Rust's standard library (and the MSVC runtime), run by DerpOS's PE loader
//! and by Windows itself. `hello-winstd size FILE` prints a file's size, `copy A B` copies a file.

mod badptr;
mod crt;
mod files;
mod memtime;
mod once;
mod poke;
mod procs;
mod race;
mod shlwapi;
mod sync;
mod tls;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("size") => match std::fs::metadata(&args[2]) {
            Ok(m) => println!("{} is {} bytes", args[2], m.len()),
            Err(e) => println!("{}: {e}", args[2]),
        },
        Some("copy") => {
            match std::fs::read(&args[2]).and_then(|data| std::fs::write(&args[3], &data).map(|()| data.len())) {
                Ok(n) => println!("copied {n} bytes"),
                Err(e) => println!("copy failed: {e}"),
            }
        }
        Some("badptr") => badptr::run(),
        Some("poke") => poke::foreign(&args[2]),
        Some("race") => race::run(),
        Some("sync") => sync::run(),
        Some("crt") => crt::run(),
        Some("shlwapi") => shlwapi::run(std::env::args().nth(2)),
        Some("once") => once::run(),
        Some("crtsys") => crt::system(),
        Some("tls") => tls::run(),
        Some("procs") => procs::run(&args[2]),
        Some("child") => procs::child(&args[2..]),
        Some("memtime") => memtime::run(),
        Some("badthread") => sync::bad_thread(),
        Some("files") => {
            if let Err(e) = files::run(&args[2]) {
                println!("files: {e}");
            }
        }
        // loads TESTDLL.DLL from disk and calls its functions
        Some("dll") => {
            use std::ffi::{CStr, c_char, c_void};
            unsafe extern "system" {
                fn LoadLibraryA(name: *const c_char) -> *mut c_void;
                fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *mut c_void;
            }
            unsafe {
                let module = LoadLibraryA(c"testdll.dll".as_ptr());
                if module.is_null() {
                    println!("dll: not found");
                    return;
                }
                let add: extern "system" fn(i32, i32) -> i32 =
                    std::mem::transmute(GetProcAddress(module, c"add".as_ptr()));
                let counter: extern "system" fn() -> i32 =
                    std::mem::transmute(GetProcAddress(module, c"counter".as_ptr()));
                let greeting: extern "system" fn() -> *const c_char =
                    std::mem::transmute(GetProcAddress(module, c"greeting".as_ptr()));
                let missing = GetProcAddress(module, c"nothing".as_ptr());
                println!(
                    "dll: add {}, counter {} {}, greeting {:?}, missing null {}",
                    add(40, 2),
                    counter(),
                    counter(),
                    CStr::from_ptr(greeting()),
                    missing.is_null()
                );
            }
        }
        // a window with the Win32 API: paints text, counts clicks and typed characters, ends with the key q
        Some("gui") => gui::run(),
        // reads values below HKEY_CURRENT_USER with the registry functions of advapi32
        Some("reg") => {
            use std::ffi::c_void;
            #[link(name = "advapi32", kind = "raw-dylib")]
            unsafe extern "system" {
                fn RegOpenKeyExW(key: isize, sub: *const u16, options: u32, access: u32, result: *mut isize) -> i32;
                fn RegQueryValueExW(
                    key: isize,
                    name: *const u16,
                    reserved: *mut u32,
                    kind: *mut u32,
                    data: *mut u8,
                    size: *mut u32,
                ) -> i32;
                fn RegEnumKeyExW(
                    key: isize,
                    index: u32,
                    name: *mut u16,
                    len: *mut u32,
                    reserved: *mut u32,
                    class: *mut u16,
                    class_len: *mut u32,
                    time: *mut c_void,
                ) -> i32;
                fn RegCloseKey(key: isize) -> i32;
            }
            let wide = |s: &str| -> Vec<u16> { s.encode_utf16().chain([0]).collect() };
            unsafe {
                let mut key = 0isize;
                let status =
                    RegOpenKeyExW(0x8000_0001u32 as i32 as isize, wide(&args[2]).as_ptr(), 0, 0x20019, &mut key);
                if status != 0 {
                    println!("reg: open failed {status}");
                    return;
                }
                let (mut kind, mut buffer, mut size) = (0u32, [0u8; 256], 256u32);
                let status = RegQueryValueExW(
                    key,
                    wide("Greeting").as_ptr(),
                    std::ptr::null_mut(),
                    &mut kind,
                    buffer.as_mut_ptr(),
                    &mut size,
                );
                let text = String::from_utf16_lossy(
                    &buffer[..size as usize]
                        .chunks(2)
                        .map(|c| u16::from_le_bytes([c[0], c.get(1).copied().unwrap_or(0)]))
                        .take_while(|&u| u != 0)
                        .collect::<Vec<u16>>(),
                );
                let missing = RegQueryValueExW(
                    key,
                    wide("Nothing").as_ptr(),
                    std::ptr::null_mut(),
                    &mut kind,
                    buffer.as_mut_ptr(),
                    &mut size,
                );
                let (mut kind2, mut size2) = (0u32, 256u32);
                let blob = RegQueryValueExW(
                    key,
                    wide("Blob").as_ptr(),
                    std::ptr::null_mut(),
                    &mut kind2,
                    buffer.as_mut_ptr(),
                    &mut size2,
                );
                println!(
                    "reg: status {status} kind {kind} Greeting={text:?} missing {missing} blob {blob} kind {kind2} {:?}",
                    &buffer[..size2 as usize]
                );
                RegCloseKey(key);
                let mut parent = 0isize;
                if RegOpenKeyExW(
                    0x8000_0001u32 as i32 as isize,
                    wide(args.get(3).map_or("", |s| s.as_str())).as_ptr(),
                    0,
                    0x20019,
                    &mut parent,
                ) == 0
                {
                    let mut names = Vec::new();
                    for i in 0.. {
                        let (mut name, mut len) = ([0u16; 64], 64u32);
                        if RegEnumKeyExW(
                            parent,
                            i,
                            name.as_mut_ptr(),
                            &mut len,
                            std::ptr::null_mut(),
                            std::ptr::null_mut(),
                            std::ptr::null_mut(),
                            std::ptr::null_mut(),
                        ) != 0
                        {
                            break;
                        }
                        names.push(String::from_utf16_lossy(&name[..len as usize]));
                    }
                    names.sort();
                    println!("reg: subkeys {names:?}");
                }
            }
        }
        // a DLL that only LoadLibrary loads: its DllMain runs before LoadLibrary returns
        Some("dllrt") => {
            use std::ffi::{c_char, c_void};
            unsafe extern "system" {
                fn LoadLibraryA(name: *const c_char) -> *mut c_void;
                fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *mut c_void;
            }
            unsafe {
                let module = LoadLibraryA(c"other.dll".as_ptr());
                let counter: extern "system" fn() -> i32 =
                    std::mem::transmute(GetProcAddress(module, c"counter".as_ptr()));
                println!("dllrt: counter {} {}", counter(), counter());
            }
        }
        // the DLL as an import of the program itself (resolved by the loader, not by GetProcAddress)
        Some("dllimport") => {
            #[link(name = "testdll", kind = "raw-dylib")]
            unsafe extern "system" {
                fn add(a: i32, b: i32) -> i32;
            }
            println!("dllimport: add {}", unsafe { add(20, 22) });
        }
        // threads: each adds up a range into a shared counter under a mutex and sends its part through a channel
        Some("threads") => {
            use std::sync::{Arc, Mutex, mpsc};
            let count: u64 = args.get(2).and_then(|n| n.parse().ok()).unwrap_or(4);
            let shared = Arc::new(Mutex::new(0u64));
            let (sender, receiver) = mpsc::channel();
            let workers: Vec<_> = (0..count)
                .map(|i| {
                    let (shared, sender) = (shared.clone(), sender.clone());
                    std::thread::spawn(move || {
                        let part: u64 = (i * 1000..(i + 1) * 1000).sum();
                        *shared.lock().unwrap() += part;
                        sender.send(part).unwrap();
                        part
                    })
                })
                .collect();
            drop(sender);
            let joined: u64 = workers.into_iter().map(|w| w.join().unwrap()).sum();
            let received: u64 = receiver.iter().sum();
            println!("threads {count}: shared {}, joined {joined}, received {received}", shared.lock().unwrap());
        }
        _ => {
            let total: u32 = (1..=10).sum();
            let words: Vec<String> = args.iter().skip(1).map(|a| a.to_uppercase()).collect();
            println!("Hello from Rust std on Windows, sum {total}, args {words:?}");
        }
    }
}

/// A small Win32 window program (user32 and gdi32), the same code runs on Windows and DerpOS.
mod gui {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU32, Ordering};

    #[repr(C)]
    struct WndClass {
        size: u32,
        style: u32,
        wndproc: unsafe extern "system" fn(isize, u32, usize, isize) -> isize,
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
    struct Paint {
        hdc: isize,
        erase: i32,
        rect: [i32; 4],
        restore: i32,
        update: i32,
        reserved: [u8; 32],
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
        fn ShowWindow(hwnd: isize, show: i32) -> i32;
        fn GetMessageW(msg: *mut Msg, hwnd: isize, min: u32, max: u32) -> i32;
        fn TranslateMessage(msg: *const Msg) -> i32;
        fn DispatchMessageW(msg: *const Msg) -> isize;
        fn DefWindowProcW(hwnd: isize, message: u32, wparam: usize, lparam: isize) -> isize;
        fn PostQuitMessage(code: i32);
        fn DestroyWindow(hwnd: isize) -> i32;
        fn BeginPaint(hwnd: isize, paint: *mut Paint) -> isize;
        fn EndPaint(hwnd: isize, paint: *const Paint) -> i32;
        fn InvalidateRect(hwnd: isize, rect: *const i32, erase: i32) -> i32;
        fn FillRect(hdc: isize, rect: *const i32, brush: isize) -> i32;
        fn SetWindowTextW(hwnd: isize, text: *const u16) -> i32;
        fn GetDlgItem(hwnd: isize, id: i32) -> isize;
        fn IsDlgButtonChecked(hwnd: isize, id: i32) -> u32;
        fn GetWindowTextW(hwnd: isize, text: *mut u16, max: i32) -> i32;
        fn RegisterRawInputDevices(devices: *const [u32; 4], count: u32, size: u32) -> i32;
        fn GetRawInputData(handle: isize, command: u32, data: *mut u32, size: *mut u32, header: u32) -> u32;
    }

    #[link(name = "gdi32", kind = "raw-dylib")]
    unsafe extern "system" {
        fn CreateSolidBrush(color: u32) -> isize;
        fn SetTextColor(hdc: isize, color: u32) -> u32;
        fn SetBkMode(hdc: isize, mode: i32) -> i32;
        fn TextOutW(hdc: isize, x: i32, y: i32, text: *const u16, length: i32) -> i32;
        #[allow(clippy::too_many_arguments)]
        fn StretchDIBits(
            h: isize,
            x: i32,
            y: i32,
            w: i32,
            t: i32,
            sx: i32,
            sy: i32,
            sw: i32,
            sh: i32,
            bits: *const u32,
            info: *const u32,
            usage: u32,
            op: u32,
        ) -> i32;
    }

    static CLICKS: AtomicU32 = AtomicU32::new(0);
    // what StretchDIBits answered (the source lines drawn), and the last key released (virtual key code)
    static BLIT: AtomicU32 = AtomicU32::new(0);
    static KEYUP: AtomicU32 = AtomicU32::new(0);
    static EDITED: Mutex<String> = Mutex::new(String::new());
    static CHECKED: AtomicU32 = AtomicU32::new(0);
    // right and middle presses, and how far the raw movement went to the right
    static RIGHT: AtomicU32 = AtomicU32::new(0);
    static MIDDLE: AtomicU32 = AtomicU32::new(0);
    static RAW: AtomicU32 = AtomicU32::new(0);
    static BUTTONS: AtomicU32 = AtomicU32::new(0);
    static TYPED: Mutex<String> = Mutex::new(String::new());

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    unsafe extern "system" fn procedure(hwnd: isize, message: u32, wparam: usize, lparam: isize) -> isize {
        unsafe {
            match message {
                0x000F => {
                    let mut paint: Paint = std::mem::zeroed();
                    let hdc = BeginPaint(hwnd, &mut paint);
                    let banner = CreateSolidBrush(0x00C06020); // BGR: a blue
                    FillRect(hdc, [0, 0, 400, 40].as_ptr(), banner);
                    SetBkMode(hdc, 1);
                    SetTextColor(hdc, 0x00FFFFFF);
                    let title = wide("Hello from a Windows GUI program");
                    TextOutW(hdc, 10, 12, title.as_ptr(), title.len() as i32 - 1);
                    SetTextColor(hdc, 0);
                    let line =
                        wide(&format!("clicks {} typed {}", CLICKS.load(Ordering::Relaxed), TYPED.lock().unwrap()));
                    TextOutW(hdc, 10, 60, line.as_ptr(), line.len() as i32 - 1);
                    // a 2x2 bitmap (BITMAPINFOHEADER: top down, 32 bit), scaled to 16x16 in the corner
                    let info: [u32; 10] = [40, 2, -2i32 as u32, 1 | 32 << 16, 0, 0, 0, 0, 0, 0];
                    let bits: [u32; 4] = [0xFF0000, 0x00FF00, 0x0000FF, 0xFFFFFF];
                    let drawn =
                        StretchDIBits(hdc, 380, 4, 16, 16, 0, 0, 2, 2, bits.as_ptr(), info.as_ptr(), 0, 0x00CC0020);
                    BLIT.store(drawn as u32, Ordering::Relaxed);
                    EndPaint(hwnd, &paint);
                    0
                }
                0x0111 => {
                    // WM_COMMAND from the button (id 7)
                    if wparam >> 16 == 0x300 && wparam & 0xFFFF == 9 {
                        // EN_CHANGE of the edit: remember its text
                        let mut buffer = [0u16; 128];
                        let n = GetWindowTextW(lparam, buffer.as_mut_ptr(), 128) as usize;
                        *EDITED.lock().unwrap() = String::from_utf16_lossy(&buffer[..n]);
                    }
                    if wparam & 0xFFFF == 10 {
                        CHECKED.store(IsDlgButtonChecked(hwnd, 10), Ordering::Relaxed);
                    }
                    if wparam & 0xFFFF == 7 {
                        let n = BUTTONS.fetch_add(1, Ordering::Relaxed) + 1;
                        let label = wide(&format!("pressed {n}"));
                        SetWindowTextW(GetDlgItem(hwnd, 8), label.as_ptr());
                    }
                    0
                }
                0x0201 => {
                    CLICKS.fetch_add(1, Ordering::Relaxed);
                    InvalidateRect(hwnd, std::ptr::null(), 1);
                    0
                }
                0x0204 => {
                    RIGHT.fetch_add(1, Ordering::Relaxed);
                    0
                }
                0x0207 => {
                    MIDDLE.fetch_add(1, Ordering::Relaxed);
                    0
                }
                0x00FF => {
                    let (mut data, mut size) = ([0u32; 12], 48u32);
                    if GetRawInputData(lparam, 0x1000_0003, data.as_mut_ptr(), &mut size, 24) == 48 {
                        RAW.fetch_add((data[9] as i32).max(0) as u32, Ordering::Relaxed);
                    }
                    0
                }
                0x0102 => {
                    let c = char::from_u32(wparam as u32).unwrap_or('?');
                    if c == 'q' {
                        DestroyWindow(hwnd);
                    } else {
                        TYPED.lock().unwrap().push(c);
                        InvalidateRect(hwnd, std::ptr::null(), 1);
                    }
                    0
                }
                0x0101 => {
                    if wparam != 0x51 {
                        KEYUP.store(wparam as u32, Ordering::Relaxed);
                    }
                    0
                }
                0x0002 => {
                    PostQuitMessage(0);
                    0
                }
                _ => DefWindowProcW(hwnd, message, wparam, lparam),
            }
        }
    }

    pub fn run() {
        unsafe {
            let class = wide("DerpGui");
            let description = WndClass {
                size: std::mem::size_of::<WndClass>() as u32,
                style: 0,
                wndproc: procedure,
                class_extra: 0,
                window_extra: 0,
                instance: 0,
                icon: 0,
                cursor: 0,
                background: 6, // COLOR_WINDOW + 1
                menu: std::ptr::null(),
                class: class.as_ptr(),
                small: 0,
            };
            RegisterClassExW(&description);
            let title = wide("Windows program on DerpOS");
            let hwnd = CreateWindowExW(
                0,
                class.as_ptr(),
                title.as_ptr(),
                0x10CF0000,
                100,
                100,
                416,
                239,
                0,
                0,
                0,
                std::ptr::null(),
            );
            if hwnd == 0 {
                println!("gui: no window");
                return;
            }
            let (button, stat) = (wide("button"), wide("static"));
            let ok = wide("Press me");
            CreateWindowExW(
                0,
                button.as_ptr(),
                ok.as_ptr(),
                0x5000_0000,
                20,
                100,
                120,
                30,
                hwnd,
                7,
                0,
                std::ptr::null(),
            );
            let none = wide("not pressed");
            CreateWindowExW(
                0,
                stat.as_ptr(),
                none.as_ptr(),
                0x5000_0000,
                160,
                105,
                200,
                20,
                hwnd,
                8,
                0,
                std::ptr::null(),
            );
            let (edit, text) = (wide("edit"), wide(""));
            CreateWindowExW(
                0,
                edit.as_ptr(),
                text.as_ptr(),
                0x5000_0000,
                20,
                150,
                200,
                24,
                hwnd,
                9,
                0,
                std::ptr::null(),
            );
            let (check, label) = (wide("button"), wide("Tick me"));
            CreateWindowExW(
                0,
                check.as_ptr(),
                label.as_ptr(),
                0x5000_0003,
                20,
                176,
                140,
                20,
                hwnd,
                10,
                0,
                std::ptr::null(),
            );
            ShowWindow(hwnd, 1);
            crate::poke::run(hwnd);
            // RAWINPUTDEVICE: usage page 1 and usage 2 (mouse), no flags, this window
            RegisterRawInputDevices(&[0x0002_0001, 0, hwnd as u32, (hwnd as u64 >> 32) as u32], 1, 16);
            let mut msg: Msg = std::mem::zeroed();
            while GetMessageW(&mut msg, 0, 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            println!(
                "gui: clicks {} typed {:?} buttons {} edit {:?} checked {} blit {} keyup {} right {} middle {} raw {}",
                CLICKS.load(Ordering::Relaxed),
                TYPED.lock().unwrap(),
                BUTTONS.load(Ordering::Relaxed),
                EDITED.lock().unwrap(),
                CHECKED.load(Ordering::Relaxed),
                BLIT.load(Ordering::Relaxed),
                KEYUP.load(Ordering::Relaxed),
                RIGHT.load(Ordering::Relaxed),
                MIDDLE.load(Ordering::Relaxed),
                // further than the window is wide: the movement went on outside it
                RAW.load(Ordering::Relaxed) > 900
            );
            crate::poke::windows();
        }
    }
}
