//! A worker thread sends `WM_CLOSE` to the main thread's window: the `PostQuitMessage` of the window procedure ends
//! the main thread's message loop, not the worker's. The same code runs on Windows and DerpOS.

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
#[derive(Default)]
struct Message {
    window: isize,
    message: u32,
    wparam: usize,
    lparam: isize,
    time: u32,
    point: [i32; 2],
    private: u32,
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
    fn GetMessageW(message: *mut Message, window: isize, first: u32, last: u32) -> i32;
    fn PeekMessageW(message: *mut Message, window: isize, first: u32, last: u32, flags: u32) -> i32;
    fn DispatchMessageW(message: *const Message) -> isize;
    fn SendMessageW(window: isize, message: u32, wparam: usize, lparam: isize) -> isize;
    fn DefWindowProcW(window: isize, message: u32, wparam: usize, lparam: isize) -> isize;
    fn PostQuitMessage(code: i32);
}

const WM_DESTROY: u32 = 2;
const WM_CLOSE: u32 = 0x10;
const WM_QUIT: u32 = 0x12;

unsafe extern "system" fn procedure(window: isize, message: u32, wparam: usize, lparam: isize) -> isize {
    unsafe {
        if message == WM_DESTROY {
            PostQuitMessage(3);
            return 0;
        }
        DefWindowProcW(window, message, wparam, lparam)
    }
}

pub fn run() {
    let name: Vec<u16> = "DerpSentQuit\0".encode_utf16().collect();
    let class = WndClass {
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
        class: name.as_ptr(),
        small: 0,
    };
    unsafe {
        RegisterClassExW(&class);
        let (n, style) = (name.as_ptr(), 0x10CF_0000);
        let window = CreateWindowExW(0, n, n, style, 100, 100, 200, 100, 0, 0, 0, std::ptr::null());
        if window == 0 {
            println!("sentquit: no window");
            return;
        }
        let worker = std::thread::spawn(move || {
            SendMessageW(window, WM_CLOSE, 0, 0);
            let mut message = Message::default();
            PeekMessageW(&mut message, 0, 0, 0, 1) != 0 && message.message == WM_QUIT
        });
        // the send is answered while this loop waits for messages
        let mut message = Message::default();
        while GetMessageW(&mut message, 0, 0, 0) > 0 {
            DispatchMessageW(&message);
        }
        println!("sentquit: main quit {} worker quit {}", message.wparam, worker.join().unwrap_or(true));
    }
}
