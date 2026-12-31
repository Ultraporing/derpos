//! The functions, structures and numbers of Windows the program uses. The structures with pointers in them have
//! their own layout for each size, as in the C headers.

pub type Handle = isize;
pub type Procedure = unsafe extern "system" fn(Handle, u32, usize, isize) -> isize;

pub const WM_DESTROY: u32 = 2;
pub const WM_SIZE: u32 = 5;
pub const WM_ACTIVATE: u32 = 6;
pub const WM_SETFOCUS: u32 = 7;
pub const WM_KILLFOCUS: u32 = 8;
pub const WM_PAINT: u32 = 0xF;
pub const WM_GETMINMAXINFO: u32 = 0x24;
pub const WM_NOTIFY: u32 = 0x4E;
pub const WM_CHAR: u32 = 0x102;
pub const WM_COMMAND: u32 = 0x111;
pub const WM_LBUTTONUP: u32 = 0x202;
pub const WM_RBUTTONDOWN: u32 = 0x204;
pub const WM_HSCROLL: u32 = 0x114;
pub const WM_VSCROLL: u32 = 0x115;
pub const SB_VERT: i32 = 1;
pub const SB_CTL: i32 = 2;
pub const CB_ADDSTRING: u32 = 0x143;
pub const CB_GETCURSEL: u32 = 0x147;
pub const CB_FINDSTRING: u32 = 0x14C;
pub const CB_SHOWDROPDOWN: u32 = 0x14F;
pub const CB_GETDROPPEDSTATE: u32 = 0x157;
pub const CB_SETCURSEL: u32 = 0x14E;
pub const TCM_GETITEMCOUNT: u32 = 0x1304;
pub const TCM_GETCURSEL: u32 = 0x130B;
pub const TCM_ADJUSTRECT: u32 = 0x1328;
pub const TCM_GETITEMW: u32 = 0x133C;
pub const TCM_INSERTITEMW: u32 = 0x133E;
pub const TCIF_TEXT: u32 = 1;
pub const TCIF_PARAM: u32 = 8;
pub const LVM_GETITEMCOUNT: u32 = 0x1004;
pub const LVM_DELETEITEM: u32 = 0x1008;
pub const LVM_DELETEALLITEMS: u32 = 0x1009;
pub const LVM_DELETECOLUMN: u32 = 0x101C;
pub const LVM_GETNEXTITEM: u32 = 0x100C;
pub const LVM_GETITEMW: u32 = 0x104B;
pub const LVM_SETITEMW: u32 = 0x104C;
pub const LVM_INSERTITEMW: u32 = 0x104D;
pub const LVM_INSERTCOLUMNW: u32 = 0x1061;
pub const LVM_GETITEMTEXTW: u32 = 0x1073;
pub const LVM_SETITEMTEXTW: u32 = 0x1074;
pub const LVIF_TEXT: u32 = 1;
pub const LVIF_PARAM: u32 = 4;

#[repr(C)]
pub struct WndClass {
    pub size: u32,
    pub style: u32,
    pub wndproc: Procedure,
    pub class_extra: i32,
    pub window_extra: i32,
    pub instance: isize,
    pub icon: isize,
    pub cursor: isize,
    pub background: isize,
    pub menu: *const u16,
    pub class: *const u16,
    pub small: isize,
}

#[repr(C)]
#[derive(Default)]
pub struct Message {
    window: Handle,
    message: u32,
    wparam: usize,
    lparam: isize,
    time: u32,
    point: [i32; 2],
}

#[repr(C)]
pub struct ScrollInfo {
    pub size: u32,
    pub mask: u32,
    pub min: i32,
    pub max: i32,
    pub page: u32,
    pub position: i32,
    pub track: i32,
}

/// `TCITEMW`
#[repr(C)]
pub struct TabItem {
    mask: u32,
    state: u32,
    state_mask: u32,
    text: *mut u16,
    room: i32,
    image: i32,
    pub param: usize,
}

impl TabItem {
    pub fn new(mask: u32, text: *mut u16, room: i32, param: usize) -> TabItem {
        TabItem { mask, state: 0, state_mask: 0, text, room, image: -1, param }
    }
}

/// `LVCOLUMNW`
#[repr(C)]
pub struct Column {
    mask: u32,
    format: i32,
    width: i32,
    text: *mut u16,
    room: i32,
    subitem: i32,
    image: i32,
    order: i32,
}

impl Column {
    /// With LVCF_WIDTH and LVCF_TEXT.
    pub fn new(text: *mut u16, width: i32) -> Column {
        Column { mask: 6, format: 0, width, text, room: 0, subitem: 0, image: 0, order: 0 }
    }
}

/// `LVITEMW`
#[repr(C)]
pub struct ListItem {
    mask: u32,
    item: i32,
    subitem: i32,
    state: u32,
    state_mask: u32,
    text: *mut u16,
    room: i32,
    image: i32,
    pub param: usize,
}

impl ListItem {
    pub fn new(mask: u32, item: usize, subitem: i32, text: *mut u16, room: i32, param: usize) -> ListItem {
        let item = item as i32;
        ListItem { mask, item, subitem, state: 0, state_mask: 0, text, room, image: 0, param }
    }
}

/// `NMHDR`; a struct of its own, so that what follows it starts where C puts it.
#[repr(C)]
pub struct Header {
    pub from: Handle,
    pub id: usize,
    pub code: u32,
}

/// `NMHDR` and what `NMLISTVIEW` adds to it.
#[repr(C)]
pub struct ListNotice {
    pub header: Header,
    pub item: i32,
    pub subitem: i32,
    pub new_state: u32,
    pub old_state: u32,
    pub changed: u32,
    pub point: [i32; 2],
    pub param: usize,
}

/// UTF-16 with a NUL, of at most 31 ASCII characters.
pub fn wide(text: &str) -> [u16; 32] {
    let mut out = [0u16; 32];
    for (unit, byte) in out.iter_mut().zip(text.bytes().take(31)) {
        *unit = byte.into();
    }
    out
}

#[cfg_attr(target_arch = "x86", link(name = "kernel32", kind = "raw-dylib", import_name_type = "undecorated"))]
#[cfg_attr(not(target_arch = "x86"), link(name = "kernel32", kind = "raw-dylib"))]
unsafe extern "system" {
    pub fn GetStdHandle(which: u32) -> Handle;
    pub fn WriteFile(file: Handle, buffer: *const u8, size: u32, done: *mut u32, overlapped: *const u8) -> i32;
    pub fn ExitProcess(code: u32) -> !;
}

#[cfg_attr(target_arch = "x86", link(name = "user32", kind = "raw-dylib", import_name_type = "undecorated"))]
#[cfg_attr(not(target_arch = "x86"), link(name = "user32", kind = "raw-dylib"))]
unsafe extern "system" {
    pub fn RegisterClassExW(class: *const WndClass) -> u16;
    pub fn CreateWindowExW(
        ex: u32,
        class: *const u16,
        title: *const u16,
        style: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        parent: Handle,
        menu: isize,
        instance: isize,
        parameter: *const u8,
    ) -> Handle;
    pub fn DestroyWindow(window: Handle) -> i32;
    pub fn ShowWindow(window: Handle, how: i32) -> i32;
    pub fn IsWindowVisible(window: Handle) -> i32;
    pub fn GetMessageW(message: *mut Message, window: Handle, min: u32, max: u32) -> i32;
    pub fn TranslateMessage(message: *const Message) -> i32;
    pub fn DispatchMessageW(message: *const Message) -> isize;
    pub fn DefWindowProcW(window: Handle, message: u32, wparam: usize, lparam: isize) -> isize;
    pub fn PostQuitMessage(code: i32);
    pub fn ValidateRect(window: Handle, rect: *const i32) -> i32;
    pub fn SendMessageW(window: Handle, message: u32, wparam: usize, lparam: isize) -> isize;
    pub fn GetDlgItem(window: Handle, id: i32) -> Handle;
    pub fn SetFocus(window: Handle) -> Handle;
    pub fn GetClientRect(window: Handle, rect: *mut [i32; 4]) -> i32;
    pub fn GetWindowTextW(window: Handle, text: *mut u16, max: i32) -> i32;
    pub fn SetScrollInfo(window: Handle, bar: i32, info: *const ScrollInfo, redraw: i32) -> i32;
    pub fn GetScrollInfo(window: Handle, bar: i32, info: *mut ScrollInfo) -> i32;
    pub fn SetScrollPos(window: Handle, bar: i32, position: i32, redraw: i32) -> i32;
    pub fn GetScrollPos(window: Handle, bar: i32) -> i32;
    pub fn GetScrollRange(window: Handle, bar: i32, min: *mut i32, max: *mut i32) -> i32;
}
