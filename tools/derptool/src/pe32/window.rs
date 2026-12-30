//! `Z32WIN.EXE`: a 32 bit program with a window (user32, gdi32): class, window and button, window and timer
//! procedures, painting, the message loop. It checks the 32 bit structures itself and ends with a code of its own for
//! the first answer that is wrong; the end through `WM_QUIT` is 7.

use super::{BASE, DATA, Program, TEXT};

mod dialog;
pub use dialog::dialogs;

const USER32: &[&str] = &[
    "RegisterClassExW",
    "CreateWindowExW",
    "DefWindowProcW",
    "DestroyWindow",
    "GetMessageW",
    "PeekMessageW",
    "TranslateMessage",
    "DispatchMessageW",
    "SendMessageW",
    "PostMessageW",
    "PostQuitMessage",
    "BeginPaint",
    "EndPaint",
    "GetClientRect",
    "FillRect",
    "SetTimer",
    "KillTimer",
    "GetDlgItem",
    "SetWindowLongW",
    "GetWindowLongW",
    "SetWindowTextW",
    "GetWindowTextW",
    "SendDlgItemMessageW",
];
const GDI32: &[&str] = &["CreateSolidBrush", "DeleteObject", "GetPixel", "SetBkMode", "SetTextColor", "TextOutW"];
const BLUE: u32 = 0x00C0_6020;
const STYLE: u32 = 0x10CF_0000;
const GUARD: u32 = 0x5AFE_5AFE;
/// An address no program has.
const NOWHERE: u32 = 0xFFFF_FF00;

/// Where the data of the program lies.
struct Places {
    class: u32,
    title: u32,
    second: u32,
    hwnd: u32,
    created: u32,
    message: u32,
    paint: u32,
    rect: u32,
    banner: u32,
}

impl Program {
    fn wide(&mut self, text: &str) -> u32 {
        let units: Vec<u8> = text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
        let at = self.space(units.len());
        let from = (at - BASE - DATA) as usize;
        self.data[from..from + units.len()].copy_from_slice(&units);
        at
    }

    /// Calls `function` with these numbers; addresses of the image go through `At`.
    fn invoke(&mut self, function: &str, args: &[Arg]) {
        for arg in args.iter().rev() {
            match *arg {
                Arg::Number(n) => self.push(n),
                Arg::At(address) => self.address(&[0x68], address),
                // push dword [address]
                Arg::Value(address) => self.address(&[0xFF, 0x35], address),
                // push dword [ebp + offset]: an argument of the window procedure
                Arg::Own(offset) => self.put(&[0xFF, 0x75, offset]),
            }
        }
        self.call(function);
    }

    /// Ends the program unless EAX is not 0.
    fn expect_some(&mut self) {
        self.put(&[0x85, 0xC0, 0x0F, 0x95, 0xC0, 0x0F, 0xB6, 0xC0]); // test eax, eax; setnz al; movzx eax, al
        self.expect(1);
    }

    /// Ends the program unless the dword at `address` is `value`.
    fn expect_at(&mut self, address: u32, value: u32) {
        self.address(&[0x81, 0x3D], address);
        self.put(&value.to_le_bytes());
        self.expect_equal();
    }

    /// The window procedure's part for `message`; `body` leaves the result in EAX.
    fn message(&mut self, message: u32, ends: &mut Vec<usize>, body: impl FnOnce(&mut Program)) {
        self.number(&[0x81, 0x7D, 0x0C], message); // cmp dword [ebp+12], message
        let other = self.forward(&[0x0F, 0x85]);
        body(self);
        ends.push(self.forward(&[0xE9]));
        self.land(other);
    }

    /// EBX = the standard output, for `print`.
    fn output(&mut self) {
        self.push(-11i32 as u32);
        self.call("GetStdHandle");
        self.put(&[0x89, 0xC3]);
    }
}

#[derive(Clone, Copy)]
enum Arg {
    Number(u32),
    At(u32),
    Value(u32),
    Own(u8),
}
use Arg::{At, Number, Own, Value};

/// The arguments of the window procedure.
const HWND: Arg = Own(8);
const MESSAGE: Arg = Own(12);
const WPARAM: Arg = Own(16);
const LPARAM: Arg = Own(20);

fn zero(p: &mut Program) {
    p.put(&[0x31, 0xC0]);
}

/// `WM_PAINT`: the structure, the client area, a blue banner that is read back, and text on it.
fn paint(p: &mut Program, at: &Places) {
    let brush = p.space(4);
    let dc = p.space(4);
    p.invoke("BeginPaint", &[HWND, At(at.paint)]);
    p.address(&[0x39, 0x05], at.paint); // the structure names the context
    p.expect_equal();
    p.address(&[0xA3], dc);
    p.expect_at(at.paint + 64, GUARD);
    p.invoke("GetClientRect", &[HWND, At(at.rect)]);
    p.expect(1);
    for edge in [8, 12] {
        // rcPaint.right and bottom are the client area's
        p.address(&[0xA1], at.paint + 8 + edge);
        p.address(&[0x3B, 0x05], at.rect + edge);
        p.expect_equal();
    }
    p.invoke("CreateSolidBrush", &[Number(BLUE)]);
    p.address(&[0xA3], brush);
    p.invoke("FillRect", &[Value(dc), At(at.banner), Value(brush)]);
    p.invoke("GetPixel", &[Value(dc), Number(5), Number(5)]);
    p.expect(BLUE);
    p.invoke("SetBkMode", &[Value(dc), Number(1)]);
    p.invoke("SetTextColor", &[Value(dc), Number(0x00FF_FFFF)]);
    let text = "Hello from 32 bit Windows";
    let wide = p.wide(text);
    p.invoke("TextOutW", &[Value(dc), Number(10), Number(12), At(wide), Number(text.len() as u32)]);
    p.expect(1);
    p.invoke("DeleteObject", &[Value(brush)]);
    p.invoke("EndPaint", &[HWND, At(at.paint)]);
    p.print("window: painted\r\n");
    zero(p);
}

/// The window procedure; returns where in the code it starts.
fn procedure(p: &mut Program, at: &Places) -> u32 {
    let start = p.function();
    p.put(&[0x55, 0x89, 0xE5, 0x53]); // push ebp; mov ebp, esp; push ebx
    p.output();
    let mut ends = Vec::new();
    // WM_CREATE: the CREATESTRUCT has the parameter, the style and the name where a 32 bit program looks
    p.message(0x01, &mut ends, |p| {
        p.put(&[0x8B, 0x4D, 0x14, 0x81, 0x39, 0x34, 0x12, 0, 0]); // mov ecx, lparam; cmp [ecx], 1234h
        p.expect_equal();
        p.put(&[0x8B, 0x4D, 0x14]);
        p.number(&[0x81, 0x79, 32], STYLE);
        p.expect_equal();
        p.put(&[0x8B, 0x4D, 0x14, 0x8B, 0x41, 36, 0x66, 0x83, 0x38, b'W']); // the first letter of the name
        p.expect_equal();
        p.address(&[0xFF, 0x05], at.created);
        zero(p);
    });
    // a message that sends one: the answers come back through both
    p.message(0x401, &mut ends, |p| {
        p.invoke("SendMessageW", &[HWND, Number(0x402), WPARAM, LPARAM]);
        p.put(&[0x40]); // inc eax
    });
    p.message(0x402, &mut ends, |p| {
        p.put(&[0x8B, 0x45, 0x10, 0x0F, 0xAF, 0x45, 0x14]); // mov eax, wparam; imul eax, lparam
    });
    p.message(0x404, &mut ends, |p| {
        p.invoke("SendMessageW", &[HWND, Number(0x404), Number(0), Number(0)]);
    });
    p.message(0x0F, &mut ends, |p| paint(p, at));
    p.message(0x113, &mut ends, |p| {
        p.invoke("KillTimer", &[HWND, Number(1)]);
        p.print("window: timer\r\n");
        zero(p);
    });
    p.message(0x201, &mut ends, |p| {
        p.print("window: click\r\n");
        zero(p);
    });
    // WM_COMMAND of the button: its number and handle
    p.message(0x111, &mut ends, |p| {
        p.put(&[0x66, 0x83, 0x7D, 0x10, 7]); // cmp word wparam, 7
        p.expect_equal();
        p.invoke("GetDlgItem", &[HWND, Number(7)]);
        p.put(&[0x39, 0x45, 0x14]); // cmp lparam, eax
        p.expect_equal();
        p.print("window: button\r\n");
        zero(p);
    });
    p.message(0x102, &mut ends, |p| {
        p.put(&[0x83, 0x7D, 0x10, b'q']);
        let other = p.forward(&[0x0F, 0x85]);
        p.invoke("DestroyWindow", &[HWND]);
        p.land(other);
        p.put(&[0x83, 0x7D, 0x10, b'd']);
        let other = p.forward(&[0x0F, 0x85]);
        p.invoke("SendMessageW", &[HWND, Number(0x404), Number(0), Number(0)]);
        p.land(other);
        zero(p);
    });
    p.message(0x02, &mut ends, |p| {
        p.print("window: destroyed\r\n");
        p.invoke("PostQuitMessage", &[Number(7)]);
        zero(p);
    });
    p.invoke("DefWindowProcW", &[HWND, MESSAGE, WPARAM, LPARAM]);
    for end in ends {
        p.land(end);
    }
    p.put(&[0x5B, 0x5D, 0xC2, 0x10, 0x00]); // pop ebx; pop ebp; ret 16
    start
}

/// The procedure of the second timer, which `DispatchMessage` calls itself; its time is that of `GetTickCount`.
fn timer_procedure(p: &mut Program) -> u32 {
    let start = p.function();
    p.put(&[0x55, 0x89, 0xE5, 0x53]);
    p.output();
    p.invoke("KillTimer", &[HWND, Number(2)]);
    p.call("GetTickCount");
    p.put(&[0x2B, 0x45, 0x14, 0x3D, 0xE8, 0x03, 0, 0]); // sub eax, time; cmp eax, 1000
    p.put(&[0x0F, 0x92, 0xC0, 0x0F, 0xB6, 0xC0]); // setb al; movzx eax, al
    p.expect(1);
    p.print("window: timer procedure\r\n");
    p.put(&[0x5B, 0x5D, 0xC2, 0x10, 0x00]);
    start
}

/// A combo box, a progress bar and a status bar: the messages whose `lparam` is an address of the program.
fn controls(p: &mut Program, at: &Places) {
    p.invoke("InitCommonControlsEx", &[Number(0)]);
    p.expect(1);
    let hwnd = Value(at.hwnd);
    let n = Number;
    for (class, id) in [("combobox", 8), ("msctls_progress32", 9), ("msctls_statusbar32", 10)] {
        let class = p.wide(class);
        let child = [n(0), At(class), n(0), n(0x5000_0000), n(200), n(100), n(120), n(90), hwnd, n(id), n(0), n(0)];
        p.invoke("CreateWindowExW", &child);
        p.expect_some();
    }
    let (item, text) = (p.wide("Item"), p.space(32));
    // CB_ADDSTRING, CB_GETLBTEXT
    p.invoke("SendDlgItemMessageW", &[hwnd, n(8), n(0x143), n(0), At(item)]);
    p.expect(0);
    p.invoke("SendDlgItemMessageW", &[hwnd, n(8), n(0x148), n(0), At(text)]);
    p.expect(4);
    p.expect_at(text, u32::from(b'I') | u32::from(b't') << 16);
    // PBM_GETRANGE with a PBRANGE
    let range = p.space(8);
    p.invoke("SendDlgItemMessageW", &[hwnd, n(9), n(0x407), n(1), At(range)]);
    p.expect(0);
    p.expect_at(range + 4, 100);
    // SB_SETPARTS, SB_SETTEXTW, SB_GETTEXTW
    let parts = p.space(8);
    p.set((parts - BASE - DATA) as usize, 100);
    p.set((parts + 4 - BASE - DATA) as usize, u32::MAX);
    p.invoke("SendDlgItemMessageW", &[hwnd, n(10), n(0x404), n(2), At(parts)]);
    p.expect(1);
    p.invoke("SendDlgItemMessageW", &[hwnd, n(10), n(0x40B), n(1), At(item)]);
    p.expect(1);
    p.invoke("SendDlgItemMessageW", &[hwnd, n(10), n(0x40D), n(1), At(text)]);
    p.expect(4);
    p.print("window: common controls\r\n");
}

/// Pointers, handles and classes that are wrong are answered with an error.
fn hostile(p: &mut Program, at: &Places) {
    p.invoke("RegisterClassExW", &[Number(NOWHERE)]);
    p.expect(0);
    let unknown = p.wide("NoSuchClass");
    let mut create = [Number(0); 12];
    create[1] = At(unknown);
    p.invoke("CreateWindowExW", &create);
    p.expect(0);
    p.invoke("DispatchMessageW", &[Number(NOWHERE)]);
    p.expect(0);
    p.invoke("SendMessageW", &[Number(0x1234_5678), Number(0x401), Number(0), Number(0)]);
    p.expect(0);
    p.invoke("BeginPaint", &[Number(0x200_0FFF), Number(NOWHERE)]);
    p.expect(0);
    p.invoke("PostMessageW", &[Value(at.hwnd), Number(0x403), Number(0), Number(0)]);
    p.expect(1);
    p.invoke("PeekMessageW", &[Number(NOWHERE), Number(0), Number(0), Number(0), Number(1)]);
    p.expect(u32::MAX);
    p.print("window: bad arguments refused\r\n");
}

pub fn window() -> Vec<u8> {
    let user = USER32.iter().map(|&n| ("USER32.dll", n)).chain(GDI32.iter().map(|&n| ("GDI32.dll", n)));
    let other = [("KERNEL32.dll", "GetTickCount"), ("COMCTL32.dll", "InitCommonControlsEx")];
    let imports: Vec<_> = other.into_iter().chain(user).collect();
    let mut p = Program::new(&imports);
    let at = Places {
        class: p.wide("Derp32"),
        title: p.wide("Window of a 32 bit program"),
        second: p.wide("32 bit window"),
        hwnd: p.space(4),
        created: p.space(4),
        message: p.space(32),
        paint: p.space(68),
        rect: p.space(16),
        banner: p.space(16),
    };
    p.set((at.message + 28 - BASE - DATA) as usize, GUARD);
    p.set((at.paint + 64 - BASE - DATA) as usize, GUARD);
    p.set((at.banner + 8 - BASE - DATA) as usize, 416);
    p.set((at.banner + 12 - BASE - DATA) as usize, 40);
    // WNDCLASSEXW: 48 bytes, the procedure at 8, the background at 32, the name at 40
    let class = p.space(48);
    let offset = (class - BASE - DATA) as usize;
    p.set(offset, 48);
    p.set(offset + 32, 6);
    p.pointer(offset + 40, at.class);

    // the procedures come first and are jumped over
    let start = p.forward(&[0xE9]);
    let window = procedure(&mut p, &at);
    p.pointer(offset + 8, BASE + window);
    let timer = BASE + timer_procedure(&mut p);
    p.land(start);

    p.output();
    p.invoke("RegisterClassExW", &[At(class)]);
    p.expect_some();
    let n = Number;
    let create =
        [n(0), At(at.class), At(at.title), n(STYLE), n(100), n(100), n(416), n(239), n(0), n(0), n(0), n(0x1234)];
    p.invoke("CreateWindowExW", &create);
    p.address(&[0xA3], at.hwnd);
    p.expect_some();
    p.expect_at(at.created, 1);
    let (button, label) = (p.wide("button"), p.wide("Press me"));
    let hwnd = Value(at.hwnd);
    let child = [n(0), At(button), At(label), n(0x5000_0000), n(20), n(100), n(120), n(30), hwnd, n(7), n(0), n(0)];
    p.invoke("CreateWindowExW", &child);
    p.expect_some();
    p.invoke("SendMessageW", &[hwnd, n(0x401), n(6), n(7)]);
    p.expect(43);
    p.invoke("SetWindowLongW", &[hwnd, n(-21i32 as u32), n(99)]);
    p.invoke("GetWindowLongW", &[hwnd, n(-21i32 as u32)]);
    p.expect(99);
    p.invoke("SetWindowTextW", &[hwnd, At(at.second)]);
    let buffer = p.space(80);
    p.invoke("GetWindowTextW", &[hwnd, At(buffer), n(40)]);
    p.expect(13);
    // the window's extra bytes: a long at every 4
    for (offset, value) in [(0, 0x1111), (4, 0x2222)] {
        p.invoke("SetWindowLongW", &[hwnd, n(offset), n(value)]);
    }
    for (offset, value) in [(0, 0x1111), (4, 0x2222)] {
        p.invoke("GetWindowLongW", &[hwnd, n(offset)]);
        p.expect(value);
    }
    controls(&mut p, &at);
    hostile(&mut p, &at);
    p.invoke("SetTimer", &[hwnd, n(1), n(10), n(0)]);
    p.expect(1);
    p.address(&[0xC7, 0x05], at.rect); // SetTimer's procedure is an address of the image
    p.fixes.push(p.code.len());
    p.put(&timer.to_le_bytes());
    p.invoke("SetTimer", &[hwnd, n(2), n(20), Value(at.rect)]);
    p.expect(2);
    p.print("window: created\r\n");

    // while (GetMessageW(&message, 0, 0, 0) > 0) { TranslateMessage; DispatchMessageW }
    let top = p.code.len();
    p.invoke("GetMessageW", &[At(at.message), n(0), n(0), n(0)]);
    p.expect_guard(at.message + 28);
    p.put(&[0x85, 0xC0]);
    let out = p.forward(&[0x0F, 0x8E]); // jle
    p.invoke("TranslateMessage", &[At(at.message)]);
    p.invoke("DispatchMessageW", &[At(at.message)]);
    let back = (top as i64 - (p.code.len() as i64 + 5)) as u32;
    p.number(&[0xE9], back);
    p.land(out);
    // WM_QUIT's wparam, at 8 in a 32 bit MSG
    p.expect_at(at.message + 8, 7);
    p.print("window: loop ended\r\n");
    p.number(&[0xB8], 7);
    p.put(&[0xC3]);
    debug_assert!(TEXT + (p.code.len() as u32) < DATA);
    p.file(false)
}

impl Program {
    /// Checks the word behind a structure and keeps EAX.
    fn expect_guard(&mut self, address: u32) {
        self.put(&[0x50]);
        self.expect_at(address, GUARD);
        self.put(&[0x58]);
    }
}
