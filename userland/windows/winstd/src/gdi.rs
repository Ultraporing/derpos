//! Off-screen drawing with GDI: memory device contexts, bitmaps, DIB sections and BitBlt. The same code runs on
//! Windows (the recorded output is in tools/derptool/src/regress/windows/gdi.txt) and on DerpOS.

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
    #[allow(clippy::too_many_arguments)]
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
    fn GetDC(hwnd: isize) -> isize;
    fn ReleaseDC(hwnd: isize, hdc: isize) -> i32;
    fn FillRect(hdc: isize, rect: *const i32, brush: isize) -> i32;
}

#[link(name = "gdi32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CreateCompatibleDC(hdc: isize) -> isize;
    fn CreateCompatibleBitmap(hdc: isize, w: i32, h: i32) -> isize;
    fn CreateDIBSection(
        hdc: isize,
        info: *const u32,
        usage: u32,
        bits: *mut *mut u32,
        section: isize,
        offset: u32,
    ) -> isize;
    fn SelectObject(hdc: isize, object: isize) -> isize;
    fn DeleteObject(object: isize) -> i32;
    fn DeleteDC(hdc: isize) -> i32;
    fn CreateSolidBrush(color: u32) -> isize;
    fn GetPixel(hdc: isize, x: i32, y: i32) -> u32;
    fn BitBlt(dest: isize, x: i32, y: i32, w: i32, h: i32, src: isize, sx: i32, sy: i32, rop: u32) -> i32;
    #[allow(clippy::too_many_arguments)]
    fn StretchBlt(
        dest: isize,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        src: isize,
        sx: i32,
        sy: i32,
        sw: i32,
        sh: i32,
        rop: u32,
    ) -> i32;
    fn PatBlt(dest: isize, x: i32, y: i32, w: i32, h: i32, rop: u32) -> i32;
    fn Ellipse(hdc: isize, left: i32, top: i32, right: i32, bottom: i32) -> i32;
}

const SRCCOPY: u32 = 0x00CC_0020;
const SRCINVERT: u32 = 0x0066_0046;
const BLACKNESS: u32 = 0x0000_0042;

unsafe extern "system" fn procedure(hwnd: isize, message: u32, wparam: usize, lparam: isize) -> isize {
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

pub fn run() {
    unsafe {
        let class = wide("DerpGdi");
        let description = WndClass {
            size: size_of::<WndClass>() as u32,
            style: 0,
            wndproc: procedure,
            class_extra: 0,
            window_extra: 0,
            instance: 0,
            icon: 0,
            cursor: 0,
            background: 6,
            menu: std::ptr::null(),
            class: class.as_ptr(),
            small: 0,
        };
        RegisterClassExW(&description);
        let title = wide("gdi");
        let hwnd =
            CreateWindowExW(0, class.as_ptr(), title.as_ptr(), 0x10CF0000, 0, 0, 200, 200, 0, 0, 0, std::ptr::null());
        if hwnd == 0 {
            println!("gdi: no window");
            return;
        }
        let hdc = GetDC(hwnd);
        // a red bitmap of 32x32 in a memory context (COLORREF is 0x00BBGGRR)
        let (mem, bitmap) = (CreateCompatibleDC(hdc), CreateCompatibleBitmap(hdc, 32, 32));
        let stock = SelectObject(mem, bitmap);
        let red = CreateSolidBrush(0x0000FF);
        FillRect(mem, [0, 0, 32, 32].as_ptr(), red);
        let (red_in, red_out) = (GetPixel(mem, 5, 5), GetPixel(mem, 40, 5));
        // a second context of 64x64, black, with the red square copied to (10, 10)
        let (other, big) = (CreateCompatibleDC(hdc), CreateCompatibleBitmap(hdc, 64, 64));
        SelectObject(other, big);
        PatBlt(other, 0, 0, 64, 64, BLACKNESS);
        let copied = BitBlt(other, 10, 10, 32, 32, mem, 0, 0, SRCCOPY);
        let (copy_in, copy_edge) = (GetPixel(other, 10, 10), GetPixel(other, 9, 9));
        // stretched over the whole 64x64
        let stretched = StretchBlt(other, 0, 0, 64, 64, mem, 0, 0, 32, 32, SRCCOPY);
        let stretch_end = GetPixel(other, 63, 63);
        // a DIB section of 8x8: the program writes the pixels (0x00RRGGBB), first row on top
        let info: [u32; 10] = [40, 8, -8i32 as u32, 1 | 32 << 16, 0, 0, 0, 0, 0, 0];
        let mut bits: *mut u32 = std::ptr::null_mut();
        let dib = CreateDIBSection(hdc, info.as_ptr(), 0, &mut bits, 0, 0);
        let have_bits = dib != 0 && !bits.is_null();
        if have_bits {
            for n in 0..64 {
                *bits.add(n) = 0x00FF_8000;
            }
        }
        let third = CreateCompatibleDC(hdc);
        SelectObject(third, dib);
        let from_dib = BitBlt(other, 0, 0, 8, 8, third, 0, 0, SRCCOPY);
        let dib_pixel = GetPixel(other, 3, 3);
        // exclusive or with the same pixels gives black again
        BitBlt(other, 0, 0, 8, 8, third, 0, 0, SRCINVERT);
        let xored = GetPixel(other, 3, 3);
        // a blue ellipse: the middle is blue, the corner is not touched
        let blue = CreateSolidBrush(0xFF0000);
        SelectObject(other, blue);
        let before = GetPixel(other, 63, 0);
        Ellipse(other, 16, 16, 48, 48);
        let (ellipse_middle, ellipse_corner) = (GetPixel(other, 32, 32), GetPixel(other, 63, 0) == before);
        // what is selected cannot be deleted; what is free can
        let busy = DeleteObject(bitmap);
        SelectObject(mem, stock);
        let free = DeleteObject(bitmap);
        let (gone, gone_copy) = (DeleteDC(mem), BitBlt(other, 0, 0, 8, 8, mem, 0, 0, SRCCOPY));
        let huge = CreateCompatibleBitmap(hdc, 100000, 100000);
        for c in [other, third] {
            DeleteDC(c);
        }
        for o in [big, dib, red, blue] {
            DeleteObject(o);
        }
        ReleaseDC(hwnd, hdc);
        DestroyWindow(hwnd);
        println!("gdi: red {red_in:06x} outside {red_out:08x} blit {copied} copy {copy_in:06x}");
        println!("gdi: edge {copy_edge:06x} stretch {stretched} {stretch_end:06x}");
        println!("gdi: dib {have_bits} {from_dib} {dib_pixel:06x} xor {xored:06x}");
        println!("gdi: ellipse {ellipse_middle:06x} {ellipse_corner} busy {busy} free {free}");
        println!("gdi: deleted {gone} {gone_copy} huge {}", huge != 0);
    }
}
