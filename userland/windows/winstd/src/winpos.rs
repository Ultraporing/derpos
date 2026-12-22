//! Window positions and sizes with their messages, WM_ERASEBKGND, GDI drawing into DIB sections and the pixel
//! functions. No window is ever shown. The same code runs on Windows (the recorded output is in
//! tools/derptool/src/regress/windows/winpos.txt) and on DerpOS.

use std::sync::Mutex;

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
    fn DefWindowProcW(hwnd: isize, message: u32, wparam: usize, lparam: isize) -> isize;
    fn DestroyWindow(hwnd: isize) -> i32;
    fn SendMessageW(hwnd: isize, message: u32, wparam: usize, lparam: isize) -> isize;
    fn SetWindowPos(hwnd: isize, after: isize, x: i32, y: i32, w: i32, h: i32, flags: u32) -> i32;
    fn MoveWindow(hwnd: isize, x: i32, y: i32, w: i32, h: i32, repaint: i32) -> i32;
    fn GetWindowRect(hwnd: isize, rect: *mut [i32; 4]) -> i32;
    fn GetClientRect(hwnd: isize, rect: *mut [i32; 4]) -> i32;
    fn ClientToScreen(hwnd: isize, point: *mut [i32; 2]) -> i32;
    fn ScreenToClient(hwnd: isize, point: *mut [i32; 2]) -> i32;
    fn MapWindowPoints(from: isize, to: isize, points: *mut [i32; 2], count: u32) -> i32;
    fn FillRect(hdc: isize, rect: *const i32, brush: isize) -> i32;
    fn GetDC(hwnd: isize) -> isize;
}

#[link(name = "gdi32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CreateCompatibleDC(hdc: isize) -> isize;
    fn CreateCompatibleBitmap(hdc: isize, w: i32, h: i32) -> isize;
    fn CreateBitmap(w: i32, h: i32, planes: u32, depth: u32, bits: *const u8) -> isize;
    fn CreateDIBSection(
        hdc: isize,
        info: *const u32,
        usage: u32,
        bits: *mut *mut u32,
        section: isize,
        offset: u32,
    ) -> isize;
    fn GetDIBits(hdc: isize, bitmap: isize, first: u32, lines: u32, bits: *mut u8, info: *mut u32, usage: u32) -> i32;
    fn SetDIBits(
        hdc: isize,
        bitmap: isize,
        first: u32,
        lines: u32,
        bits: *const u8,
        info: *const u32,
        usage: u32,
    ) -> i32;
    fn GetObjectW(object: isize, size: i32, out: *mut u8) -> i32;
    fn SelectObject(hdc: isize, object: isize) -> isize;
    fn DeleteObject(object: isize) -> i32;
    fn DeleteDC(hdc: isize) -> i32;
    fn CreateSolidBrush(color: u32) -> isize;
    fn GetPixel(hdc: isize, x: i32, y: i32) -> u32;
    fn SetPixel(hdc: isize, x: i32, y: i32, color: u32) -> u32;
    fn BitBlt(dest: isize, x: i32, y: i32, w: i32, h: i32, src: isize, sx: i32, sy: i32, rop: u32) -> i32;
    fn SetBkColor(hdc: isize, color: u32) -> u32;
    fn TextOutW(hdc: isize, x: i32, y: i32, text: *const u16, length: i32) -> i32;
    fn Rectangle(hdc: isize, left: i32, top: i32, right: i32, bottom: i32) -> i32;
    fn Ellipse(hdc: isize, left: i32, top: i32, right: i32, bottom: i32) -> i32;
    fn MoveToEx(hdc: isize, x: i32, y: i32, old: *mut [i32; 2]) -> i32;
    fn LineTo(hdc: isize, x: i32, y: i32) -> i32;
    fn GdiFlush() -> i32;
    fn GetStockObject(object: i32) -> isize;
}

static SEEN: Mutex<String> = Mutex::new(String::new());

unsafe extern "system" fn procedure(hwnd: isize, message: u32, wparam: usize, lparam: isize) -> isize {
    let name = match message {
        3 => "move",
        5 => "size",
        _ => return unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    };
    let (low, high) = (lparam as u16 as i16, (lparam >> 16) as u16 as i16);
    SEEN.lock().unwrap().push_str(&format!(" {name} {low},{high}"));
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn seen() -> String {
    std::mem::take(&mut *SEEN.lock().unwrap())
}

fn register(name: &[u16], background: isize) {
    let description = WndClass {
        size: size_of::<WndClass>() as u32,
        style: 0,
        wndproc: procedure,
        class_extra: 0,
        window_extra: 0,
        instance: 0,
        icon: 0,
        cursor: 0,
        background,
        menu: std::ptr::null(),
        class: name.as_ptr(),
        small: 0,
    };
    unsafe { RegisterClassExW(&description) };
}

fn create(class: &[u16], style: u32, [x, y, w, h]: [i32; 4]) -> isize {
    let title = wide("positions");
    unsafe { CreateWindowExW(0, class.as_ptr(), title.as_ptr(), style, x, y, w, h, 0, 0, 0, std::ptr::null()) }
}

fn rects(hwnd: isize) -> String {
    let (mut outer, mut inner, mut at) = ([0; 4], [0; 4], [0; 2]);
    unsafe {
        GetWindowRect(hwnd, &mut outer);
        GetClientRect(hwnd, &mut inner);
        ClientToScreen(hwnd, &mut at);
    }
    format!("{outer:?} {inner:?} {at:?}")
}

fn windows() {
    let class = wide("DerpPos");
    let brush = unsafe { CreateSolidBrush(0x0030_2010) };
    register(&class, brush);
    let hwnd = create(&class, 0x00CF_0000, [40, 50, 300, 200]);
    if hwnd == 0 {
        println!("pos: no window");
        return;
    }
    println!("pos: created {}", rects(hwnd));
    seen();
    let moved = unsafe { SetWindowPos(hwnd, 0, 60, 70, 320, 240, 0x14) };
    println!("pos: set {moved}{} {}", seen(), rects(hwnd));
    unsafe { MoveWindow(hwnd, 80, 90, 320, 240, 0) };
    println!("pos: move{} {}", seen(), rects(hwnd));
    unsafe { SetWindowPos(hwnd, 0, 0, 0, 200, 150, 0x16) };
    println!("pos: size{} {}", seen(), rects(hwnd));
    unsafe { SetWindowPos(hwnd, 0, 80, 90, 0, 0, 0x15) };
    println!("pos: same{}.", seen());
    let popup = create(&class, 0x8000_0000, [10, 20, 100, 80]);
    let mut point = [200, 150];
    let mut points = [[0, 0], [5, 6]];
    unsafe {
        ScreenToClient(hwnd, &mut point);
        let shift = MapWindowPoints(hwnd, popup, points.as_mut_ptr(), 2);
        println!("pos: popup {} client {point:?} map {shift:08x} {points:?}", rects(popup));
        let memory = CreateCompatibleDC(0);
        let other = CreateCompatibleBitmap(GetDC(0), 8, 8);
        SelectObject(memory, other);
        let erased = SendMessageW(popup, 0x14, memory as usize, 0);
        println!("pos: erase {erased} {:06x}", GetPixel(memory, 3, 3));
        DeleteDC(memory);
        DeleteObject(other);
        DestroyWindow(popup);
        DestroyWindow(hwnd);
    }
}

fn header(width: i32, height: i32, depth: u32) -> [u32; 10] {
    [40, width as u32, height as u32, 1 | depth << 16, 0, 0, 0, 0, 0, 0]
}

/// Drawing with every GDI function into a DIB section of 32x32, then reading the program's own memory.
unsafe fn dib(top_down: bool) {
    unsafe {
        let memory = CreateCompatibleDC(0);
        let mut bits: *mut u32 = std::ptr::null_mut();
        let height = if top_down { -32 } else { 32 };
        let section = CreateDIBSection(0, header(32, height, 32).as_ptr(), 0, &mut bits, 0, 0);
        if section == 0 {
            println!("dib: no section");
            return;
        }
        SelectObject(memory, section);
        let red = CreateSolidBrush(0x0000_00FF);
        FillRect(memory, [0, 0, 8, 8].as_ptr(), red);
        SetPixel(memory, 9, 1, 0x0000_FF00);
        SetBkColor(memory, 0x00FF_0000);
        let space = wide(" ");
        TextOutW(memory, 16, 0, space.as_ptr(), 1);
        SelectObject(memory, red);
        SelectObject(memory, GetStockObject(6));
        Rectangle(memory, 0, 16, 8, 24);
        Ellipse(memory, 16, 16, 32, 32);
        MoveToEx(memory, 12, 10, std::ptr::null_mut());
        LineTo(memory, 12, 14);
        BitBlt(memory, 24, 8, 4, 4, memory, 0, 0, 0x00CC_0020);
        GdiFlush();
        let at = |x: usize, y: usize| *bits.add(if top_down { y * 32 + x } else { (31 - y) * 32 + x }) & 0xFF_FFFF;
        println!(
            "dib: {top_down} fill {:06x} {:06x} pixel {:06x} text {:06x} rect {:06x} {:06x}",
            at(3, 3),
            at(8, 8),
            at(9, 1),
            at(16, 0),
            at(0, 16),
            at(4, 20)
        );
        println!(
            "dib: ellipse {:06x} {:06x} line {:06x} {:06x} blit {:06x} {:06x} get {:06x}",
            at(24, 24),
            at(31, 31),
            at(12, 12),
            at(12, 14),
            at(25, 9),
            at(28, 8),
            GetPixel(memory, 3, 3)
        );
        // the program writes, GDI reads
        *bits.add(if top_down { 5 * 32 + 20 } else { 26 * 32 + 20 }) = 0x0012_3456;
        let mut object = [0u8; 32];
        let size = GetObjectW(section, 32, object.as_mut_ptr());
        let word = |n: usize| i32::from_le_bytes(object[n..n + 4].try_into().unwrap());
        println!(
            "dib: own {:06x} object {size} {}x{} row {} depth {}",
            GetPixel(memory, 20, 5),
            word(4),
            word(8),
            word(12),
            object[18]
        );
        DeleteDC(memory);
        DeleteObject(section);
        DeleteObject(red);
    }
}

unsafe fn bitmaps() {
    unsafe {
        // 3x2 with 32 bits: rows from the top
        let colors: [u32; 6] = [0x11_2233, 0x44_5566, 0x77_8899, 0xAA_BBCC, 0xDD_EEFF, 0x01_0203];
        let made = CreateBitmap(3, 2, 1, 32, colors.as_ptr().cast());
        let memory = CreateCompatibleDC(0);
        SelectObject(memory, made);
        println!("bits: made {:06x} {:06x}", GetPixel(memory, 0, 0), GetPixel(memory, 2, 1));
        let spare = CreateCompatibleBitmap(GetDC(0), 1, 1);
        DeleteDC(memory);
        let screen = CreateCompatibleDC(0);
        let mut out = [0u32; 6];
        let lines = GetDIBits(screen, made, 0, 2, out.as_mut_ptr().cast(), header(3, 2, 32).as_mut_ptr(), 0);
        println!("bits: up {lines} {:06x} {:06x}", out[0] & 0xFF_FFFF, out[3] & 0xFF_FFFF);
        let mut narrow = [0u8; 24];
        let lines = GetDIBits(screen, made, 0, 2, narrow.as_mut_ptr(), header(3, -2, 24).as_mut_ptr(), 0);
        println!("bits: 24 {lines} {:02x?} {:02x?}", &narrow[..6], &narrow[12..18]);
        let target = CreateCompatibleBitmap(GetDC(0), 3, 2);
        // one line of a bottom-up picture from line 1: the top row
        let set = SetDIBits(screen, target, 1, 1, colors.as_ptr().cast(), header(3, 2, 32).as_ptr(), 0);
        let mut info = header(0, 0, 0);
        let described = GetDIBits(screen, target, 0, 0, std::ptr::null_mut(), info.as_mut_ptr(), 0);
        let mut back = [0u32; 6];
        GetDIBits(screen, target, 0, 2, back.as_mut_ptr().cast(), header(3, -2, 32).as_mut_ptr(), 0);
        println!(
            "bits: set {set} {described} {}x{} {:06x} {:06x}",
            info[1],
            info[2],
            back[0] & 0xFF_FFFF,
            back[3] & 0xFF_FFFF
        );
        let mono = CreateBitmap(9, 1, 1, 1, [0x80u8, 0x80].as_ptr());
        SelectObject(screen, mono);
        println!(
            "bits: mono {:06x} {:06x} {:06x}",
            GetPixel(screen, 0, 0),
            GetPixel(screen, 1, 0),
            GetPixel(screen, 8, 0)
        );
        DeleteDC(screen);
        for object in [made, target, mono, spare] {
            DeleteObject(object);
        }
    }
}

pub fn run() {
    windows();
    unsafe {
        dib(true);
        dib(false);
        bitmaps();
    }
}
