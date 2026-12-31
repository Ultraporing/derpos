//! The window layer's controls for 64 and 32 bit (#240): tab control, list view, editable combo box, scroll bars,
//! focus messages and `WM_GETMINMAXINFO`. It prints what it is told; `derptool regress` clicks and types. No standard
//! library: `derptool` builds it with the compiler alone, so that both sizes have their own structure layouts.

#![no_std]
#![no_main]
// the loops of memset and the like must not become calls of themselves
#![no_builtins]

#[path = "../../children/src/mem.rs"]
mod mem;
mod messages;
mod text;
mod win;

use text::Line;
use win::*;

/// The controls' ids.
const TABS: isize = 1;
const LIST: isize = 2;
const COMBO: isize = 3;
const EDIT: isize = 4;
const BAR: isize = 5;
const BUTTON: isize = 6;
const LABEL: isize = 7;

fn item(window: Handle, id: isize) -> Handle {
    unsafe { GetDlgItem(window, id as i32) }
}

fn send<T>(window: Handle, id: isize, message: u32, wparam: usize, lparam: *mut T) -> isize {
    unsafe { SendMessageW(item(window, id), message, wparam, lparam as isize) }
}

fn ask(window: Handle, id: isize, message: u32, wparam: usize) -> isize {
    send(window, id, message, wparam, core::ptr::null_mut::<u8>())
}

fn create_controls(window: Handle) {
    let visible = 0x5000_0000;
    let list: [(&str, &str, u32, [i32; 4], isize); 7] = [
        ("SysTabControl32", "", visible | 0x1_0000, [10, 10, 300, 110], TABS),
        ("SysListView32", "", visible | 0x1_0001, [10, 130, 300, 110], LIST),
        ("COMBOBOX", "", visible | 0x1_0002, [320, 10, 140, 110], COMBO),
        ("EDIT", "", visible | 0x81_0000, [320, 140, 140, 22], EDIT),
        ("SCROLLBAR", "", visible | 0x1_0000, [320, 180, 140, 17], BAR),
        // BS_NOTIFY
        ("BUTTON", "Notify", visible | 0x1_4000, [320, 210, 80, 24], BUTTON),
        ("STATIC", "page of the first tab", visible, [20, 40, 200, 16], LABEL),
    ];
    for (class, caption, style, [x, y, width, height], id) in list {
        let (class, caption) = (wide(class), wide(caption));
        let none = core::ptr::null();
        unsafe {
            CreateWindowExW(0, class.as_ptr(), caption.as_ptr(), style, x, y, width, height, window, id, 0, none)
        };
    }
}

fn fill_tabs(window: Handle) {
    for (n, name) in ["General", "Advanced"].into_iter().enumerate() {
        let mut name = wide(name);
        let mut tab = TabItem::new(TCIF_TEXT | TCIF_PARAM, name.as_mut_ptr(), 0, 40 + n);
        send(window, TABS, TCM_INSERTITEMW, n, &mut tab);
    }
    let mut buffer = [0u16; 16];
    let mut tab = TabItem::new(TCIF_TEXT | TCIF_PARAM, buffer.as_mut_ptr(), 16, 0);
    send(window, TABS, TCM_GETITEMW, 1, &mut tab);
    let mut rect = [10, 10, 310, 120];
    send(window, TABS, TCM_ADJUSTRECT, 0, &mut rect);
    let mut line = Line::new("tabs ");
    line.number(ask(window, TABS, TCM_GETITEMCOUNT, 0)).number(ask(window, TABS, TCM_GETCURSEL, 0));
    line.wide(&buffer).number(tab.param as isize);
    for value in rect {
        line.number(value as isize);
    }
    line.say();
}

fn fill_list(window: Handle) {
    for (n, (name, width)) in [("Name", 180), ("Size", 100)].into_iter().enumerate() {
        let mut name = wide(name);
        let mut column = Column::new(name.as_mut_ptr(), width);
        send(window, LIST, LVM_INSERTCOLUMNW, n, &mut column);
    }
    let mut digit = *b"0";
    for row in 0..12usize {
        let mut name = wide("row A");
        name[4] += row as u16;
        let mut entry = ListItem::new(LVIF_TEXT | LVIF_PARAM, row, 0, name.as_mut_ptr(), 0, 100 + row);
        send(window, LIST, LVM_INSERTITEMW, 0, &mut entry);
        digit[0] = b'0' + (row % 10) as u8;
        let mut size = wide(core::str::from_utf8(&digit).unwrap_or("?"));
        let mut entry = ListItem::new(LVIF_TEXT, row, 1, size.as_mut_ptr(), 0, 0);
        send(window, LIST, LVM_SETITEMTEXTW, row, &mut entry);
    }
    let mut buffer = [0u16; 16];
    let mut wanted = ListItem::new(LVIF_TEXT | LVIF_PARAM, 2, 0, buffer.as_mut_ptr(), 16, 0);
    send(window, LIST, LVM_GETITEMW, 0, &mut wanted);
    let param = wanted.param;
    let mut size = [0u16; 8];
    let mut wanted = ListItem::new(LVIF_TEXT, 3, 1, size.as_mut_ptr(), 8, 0);
    let length = send(window, LIST, LVM_GETITEMTEXTW, 3, &mut wanted);
    let mut line = Line::new("list ");
    line.number(ask(window, LIST, LVM_GETITEMCOUNT, 0)).wide(&buffer).number(param as isize);
    // LVNI_SELECTED
    let selected = send(window, LIST, LVM_GETNEXTITEM, usize::MAX, 2 as *mut u8);
    line.wide(&size).number(length).number(selected);
    line.say();
}

fn fill_others(window: Handle) {
    for name in ["apple", "banana", "cherry"] {
        let mut name = wide(name);
        send(window, COMBO, CB_ADDSTRING, 0, name.as_mut_ptr());
    }
    let mut wanted = wide("CHER");
    let found = send(window, COMBO, CB_FINDSTRING, usize::MAX, wanted.as_mut_ptr());
    ask(window, COMBO, CB_SETCURSEL, 1);
    let mut buffer = [0u16; 16];
    unsafe { GetWindowTextW(item(window, COMBO), buffer.as_mut_ptr(), 16) };
    let mut line = Line::new("combo ");
    line.number(found).wide(&buffer).say();

    let mut info = ScrollInfo { size: 28, mask: 7, min: 0, max: 99, page: 10, position: 20, track: 0 };
    unsafe { SetScrollInfo(item(window, BAR), SB_CTL, &info, 1) };
    info = ScrollInfo { size: 28, mask: 7, min: 0, max: 49, page: 10, position: 500, track: 0 };
    let clamped = unsafe { SetScrollInfo(window, SB_VERT, &info, 1) };
    let (mut low, mut high) = (-1, -1);
    unsafe { GetScrollRange(item(window, BAR), SB_CTL, &mut low, &mut high) };
    let mut line = Line::new("scroll ");
    line.number(clamped as isize).number(low as isize).number(high as isize);
    line.number(unsafe { GetScrollPos(item(window, BAR), SB_CTL) } as isize);
    unsafe { SetScrollPos(window, SB_VERT, 0, 1) };
    line.number(unsafe { GetScrollPos(window, SB_VERT) } as isize).say();
}

/// What a program must not be able to do: bad pointers, sizes and indexes are refused.
fn hostile(window: Handle) {
    let bad = 0x10 as *mut u8;
    let mut results = Line::new("hostile ");
    results.number(send(window, TABS, TCM_INSERTITEMW, 0, bad));
    results.number(send(window, TABS, TCM_GETITEMW, 0, bad));
    results.number(send(window, LIST, LVM_INSERTITEMW, 0, bad));
    results.number(send(window, LIST, LVM_GETITEMW, 0, bad));
    results.number(send(window, LIST, LVM_INSERTCOLUMNW, 0, bad));
    let mut entry = ListItem::new(LVIF_TEXT, 9999, 0, 0x10 as *mut u16, 16, 0);
    results.number(send(window, LIST, LVM_SETITEMW, 0, &mut entry));
    let mut entry = ListItem::new(LVIF_TEXT, 0, 999, 0x10 as *mut u16, 16, 0);
    results.number(send(window, LIST, LVM_SETITEMTEXTW, 0, &mut entry));
    results.number(unsafe { SetScrollInfo(window, SB_VERT, 0x10 as *const ScrollInfo, 1) } as isize);
    results.number(unsafe { GetScrollInfo(window, 7, bad.cast()) } as isize);
    results.say();
    // a list that takes all it may: the window's room ends, not the kernel's
    let mut long = [b'x' as u16; 200];
    long[199] = 0;
    let mut added = 0;
    for n in 0..10000 {
        let mut entry = ListItem::new(LVIF_TEXT, n, 0, long.as_mut_ptr(), 0, 0);
        if send(window, LIST, LVM_INSERTITEMW, 0, &mut entry) < 0 {
            break;
        }
        added += 1;
    }
    let mut line = Line::new("bounded ");
    line.number(isize::from(added > 100 && added < 4096)).say();
    // columns that come and go change what every row holds; the rows are still counted right when they leave
    let mut name = wide("First");
    let mut column = Column::new(name.as_mut_ptr(), 40);
    send(window, LIST, LVM_INSERTCOLUMNW, 0, &mut column);
    for _ in 0..added + 12 {
        ask(window, LIST, LVM_DELETEITEM, 0);
    }
    ask(window, LIST, LVM_DELETECOLUMN, 0);
    let mut entry = ListItem::new(LVIF_TEXT, 0, 0, long.as_mut_ptr(), 0, 0);
    let mut line = Line::new("again ");
    line.number(send(window, LIST, LVM_INSERTITEMW, 0, &mut entry)).say();
    // a text longer than a cell is cut, not dropped
    let mut longer = [b'y' as u16; 300];
    longer[299] = 0;
    let mut entry = ListItem::new(LVIF_TEXT, 0, 0, longer.as_mut_ptr(), 0, 0);
    send(window, LIST, LVM_SETITEMTEXTW, 0, &mut entry);
    let mut buffer = [0u16; 320];
    let mut wanted = ListItem::new(LVIF_TEXT, 0, 0, buffer.as_mut_ptr(), 320, 0);
    let mut line = Line::new("cut ");
    line.number(send(window, LIST, LVM_GETITEMTEXTW, 0, &mut wanted)).say();
    ask(window, LIST, LVM_DELETEALLITEMS, 0);
    let mut line = Line::new("emptied ");
    line.number(ask(window, LIST, LVM_GETITEMCOUNT, 0)).say();
}

fn typed(window: Handle, key: u8) {
    match key {
        b'f' => unsafe {
            SetFocus(item(window, EDIT));
        },
        b'h' => hostile(window),
        b'i' => {
            let mut buffer = [0u16; 32];
            unsafe { GetWindowTextW(item(window, COMBO), buffer.as_mut_ptr(), 32) };
            let mut line = Line::new("field ");
            line.wide(&buffer).number(ask(window, COMBO, CB_GETCURSEL, 0)).say();
        }
        b'p' => unsafe {
            // the second page: the first page's label goes, and comes back
            let label = item(window, LABEL);
            let before = ShowWindow(label, 0);
            let mut line = Line::new("page ");
            line.number(before as isize).number(IsWindowVisible(label) as isize);
            ShowWindow(label, 5);
            line.number(IsWindowVisible(label) as isize);
            // a hidden combo box opens no list
            let combo = item(window, COMBO);
            ShowWindow(combo, 0);
            ask(window, COMBO, CB_SHOWDROPDOWN, 1);
            line.number(ask(window, COMBO, CB_GETDROPPEDSTATE, 0));
            ShowWindow(combo, 5);
            line.say();
        },
        b'q' => unsafe {
            DestroyWindow(window);
        },
        _ => {}
    }
}

unsafe extern "system" fn procedure(window: Handle, message: u32, wparam: usize, lparam: isize) -> isize {
    match message {
        WM_PAINT => unsafe {
            ValidateRect(window, core::ptr::null());
        },
        WM_CHAR => typed(window, wparam as u8),
        // a click on the background leaves the focus where it is: the right button gives the window the keys
        WM_RBUTTONDOWN => unsafe {
            SetFocus(window);
        },
        WM_LBUTTONUP => Line::new("release").say(),
        WM_DESTROY => unsafe { PostQuitMessage(0) },
        _ => {
            if !messages::seen(window, message, wparam, lparam) {
                return unsafe { DefWindowProcW(window, message, wparam, lparam) };
            }
        }
    }
    0
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    Line::new("controls: a panic").say();
    // SAFETY: ends the process
    unsafe { ExitProcess(3) }
}

#[unsafe(no_mangle)]
pub extern "system" fn start() -> ! {
    let class = wide("DerpControls");
    let description = WndClass {
        size: size_of::<WndClass>() as u32,
        style: 0,
        wndproc: procedure,
        class_extra: 0,
        window_extra: 0,
        instance: 0,
        icon: 0,
        cursor: 0,
        background: 16,
        menu: core::ptr::null(),
        class: class.as_ptr(),
        small: 0,
    };
    unsafe {
        RegisterClassExW(&description);
        let title = wide("Controls");
        // WS_OVERLAPPEDWINDOW | WS_VISIBLE | WS_VSCROLL
        let style = 0x10EF_0000;
        let none = core::ptr::null();
        let window = CreateWindowExW(0, class.as_ptr(), title.as_ptr(), style, 300, 150, 500, 320, 0, 0, 0, none);
        if window != 0 {
            create_controls(window);
            fill_tabs(window);
            fill_list(window);
            fill_others(window);
            let mut client = [0i32; 4];
            GetClientRect(window, &mut client);
            let mut line = Line::new("client ");
            line.number(client[2] as isize).number(client[3] as isize).say();
            let mut message = Message::default();
            while GetMessageW(&mut message, 0, 0, 0) > 0 {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        Line::new("end").say();
        ExitProcess(0)
    }
}
