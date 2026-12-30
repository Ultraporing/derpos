//! Dialogs: a window made from a dialog template (in memory or a resource) with the system's controls, its procedure,
//! and the modal loop. The template's units become pixels of the 8 by 16 font: 2 by 2 per unit.

use crate::resources::{self, RT_DIALOG, read};
use crate::user32::{Msg, SendMessageW, Sleep, Step, WM_COMMAND, step};
use core::sync::atomic::{AtomicBool, Ordering};

type DialogProc = unsafe extern "system" fn(isize, u32, usize, isize) -> isize;

#[repr(C)]
struct WndClass {
    size: u32,
    style: u32,
    wndproc: DialogProc,
    class_extra: i32,
    window_extra: i32,
    instance: usize,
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
        instance: usize,
        param: usize,
    ) -> isize;
    fn DestroyWindow(window: isize) -> i32;
    fn IsWindow(window: isize) -> i32;
    fn ShowWindow(window: isize, show: i32) -> i32;
    fn AdjustWindowRect(rect: *mut [i32; 4], style: u32, menu: i32) -> i32;
    fn DefWindowProcW(window: isize, message: u32, wparam: usize, lparam: isize) -> isize;
    #[cfg_attr(target_arch = "x86", link_name = "GetWindowLongW")]
    fn GetWindowLongPtrW(window: isize, index: i32) -> isize;
    #[cfg_attr(target_arch = "x86", link_name = "SetWindowLongW")]
    fn SetWindowLongPtrW(window: isize, index: i32, value: isize) -> isize;
    fn GetDlgItem(window: isize, id: i32) -> isize;
    fn EnableWindow(window: isize, enable: i32) -> i32;
    fn IsWindowEnabled(window: isize) -> i32;
    fn SetFocus(window: isize) -> isize;
    fn GetNextDlgTabItem(dialog: isize, control: isize, previous: i32) -> isize;
    fn DerpDialogKey(dialog: isize, message: u32, wparam: usize) -> u32;
    fn SetWindowTextW(window: isize, text: *const u16) -> i32;
    fn GetWindowTextW(window: isize, text: *mut u16, max: i32) -> i32;
}

// the window's extra bytes (the kernel keeps five slots), one after the other as wide as a pointer
const DWLP_MSGRESULT: i32 = 0;
const DWLP_DLGPROC: i32 = size_of::<usize>() as i32;
const ENDED: i32 = 3 * DWLP_DLGPROC;
const RESULT: i32 = 4 * DWLP_DLGPROC;

const DS_SETFONT: u32 = 0x40;
const WS_CHILD: u32 = 0x4000_0000;
const WS_VISIBLE: u32 = 0x1000_0000;
const WM_CLOSE: u32 = 0x0010;
const WM_KEYDOWN: u32 = 0x0100;
const WM_SYSCHAR: u32 = 0x0106;
const WM_INITDIALOG: u32 = 0x0110;
const DM_GETDEFID: u32 = 0x0400;
const DM_SETDEFID: u32 = 0x0401;
const IDCANCEL: usize = 2;
const USEDEFAULT: i32 = i32::MIN;

const CLASS: [u16; 11] = wide(*b"DerpDialog\0");
const BUTTON: [u16; 7] = wide(*b"button\0");
const EDIT: [u16; 5] = wide(*b"edit\0");
const STATIC: [u16; 7] = wide(*b"static\0");
const LISTBOX: [u16; 8] = wide(*b"listbox\0");
const COMBOBOX: [u16; 9] = wide(*b"combobox\0");
const EMPTY: [u16; 1] = [0];

const fn wide<const N: usize>(text: [u8; N]) -> [u16; N] {
    let mut out = [0u16; N];
    let mut i = 0;
    while i < N {
        out[i] = text[i] as u16;
        i += 1;
    }
    out
}

unsafe extern "system" fn dialog_procedure(window: isize, message: u32, wparam: usize, lparam: isize) -> isize {
    unsafe {
        let procedure = GetWindowLongPtrW(window, DWLP_DLGPROC);
        if procedure != 0 {
            let procedure: DialogProc = core::mem::transmute(procedure);
            // WM_INITDIALOG answers itself: true lets the system set the focus
            if message == WM_INITDIALOG {
                return procedure(window, message, wparam, lparam);
            }
            if procedure(window, message, wparam, lparam) != 0 {
                return GetWindowLongPtrW(window, DWLP_MSGRESULT);
            }
            if message == WM_CLOSE {
                SendMessageW(window, WM_COMMAND, IDCANCEL, 0);
                return 0;
            }
            if matches!(message, DM_GETDEFID | DM_SETDEFID) {
                return DerpDialogKey(window, message, wparam) as isize;
            }
        }
        DefWindowProcW(window, message, wparam, lparam)
    }
}

/// Where the reading of a template stands.
struct Reader(*const u8);

impl Reader {
    /// # Safety
    /// The template goes on for that many bytes.
    unsafe fn take<T: Copy>(&mut self) -> T {
        unsafe {
            let value = read::<T>(self.0);
            self.0 = self.0.add(size_of::<T>());
            value
        }
    }

    /// A string, or a number marked with 0xFFFF: (the string, the number).
    unsafe fn name(&mut self) -> (*const u16, u16) {
        unsafe {
            if read::<u16>(self.0) == 0xFFFF {
                self.0 = self.0.add(2);
                return (EMPTY.as_ptr(), self.take());
            }
            let text = self.0.cast::<u16>();
            for _ in 0..1024 {
                if self.take::<u16>() == 0 {
                    break;
                }
            }
            (text, 0)
        }
    }

    fn align(&mut self) {
        self.0 = self.0.wrapping_add((4 - self.0 as usize % 4) % 4);
    }
}

struct Item {
    style: u32,
    place: [i16; 4],
    id: u32,
}

/// Creates one control of the template below `dialog`; answers its handle (0 for classes there are none of).
unsafe fn control(reader: &mut Reader, extended: bool, dialog: isize) -> isize {
    unsafe {
        reader.align();
        let item = if extended {
            let [_help, _ex, style]: [u32; 3] = reader.take();
            let place = reader.take();
            Item { style, place, id: reader.take() }
        } else {
            let [style, _ex]: [u32; 2] = reader.take();
            let place = reader.take();
            Item { style, place, id: reader.take::<u16>() as u32 }
        };
        let (class, atom) = reader.name();
        let (title, _) = reader.name();
        let extra = reader.take::<u16>() as usize;
        reader.0 = reader.0.add(extra);
        let class = match atom {
            0 => class,
            0x80 => BUTTON.as_ptr(),
            0x81 => EDIT.as_ptr(),
            0x82 => STATIC.as_ptr(),
            0x83 => LISTBOX.as_ptr(),
            0x85 => COMBOBOX.as_ptr(),
            _ => return 0,
        };
        let [x, y, w, h] = item.place.map(|v| v as i32 * 2);
        let style = item.style | WS_CHILD | WS_VISIBLE;
        CreateWindowExW(0, class, title, style, x, y, w, h, dialog, item.id as isize, 0, 0)
    }
}

/// Makes the dialog of a template: the window, its controls, then `WM_INITDIALOG`.
unsafe fn create(module: usize, template: *const u8, parent: isize, procedure: usize, param: isize) -> isize {
    static REGISTERED: AtomicBool = AtomicBool::new(false);
    if template.is_null() {
        return 0;
    }
    unsafe {
        if !REGISTERED.swap(true, Ordering::AcqRel) {
            let class = WndClass {
                size: size_of::<WndClass>() as u32,
                style: 0,
                wndproc: dialog_procedure,
                class_extra: 0,
                window_extra: 40,
                instance: 0,
                icon: 0,
                cursor: 0,
                background: 16, // COLOR_BTNFACE + 1
                menu: core::ptr::null(),
                class: CLASS.as_ptr(),
                small: 0,
            };
            RegisterClassExW(&class);
        }
        let mut reader = Reader(template);
        let extended = read::<u32>(template) == 0xFFFF_0001;
        let style: u32 = if extended {
            let [_version, _help, _ex, style]: [u32; 4] = reader.take();
            style
        } else {
            let [style, _ex]: [u32; 2] = reader.take();
            style
        };
        let count: u16 = reader.take();
        let [_x, _y, width, height]: [i16; 4] = reader.take();
        let (menu_name, menu_id) = reader.name();
        let _class = reader.name();
        let (title, _) = reader.name();
        if style & DS_SETFONT != 0 {
            // size (and in the extended form weight, italic and character set), then the face
            reader.0 = reader.0.add(if extended { 6 } else { 2 });
            reader.name();
        }
        let menu = if menu_id != 0 {
            resources::LoadMenuW(module, menu_id as usize)
        } else if read::<u16>(menu_name.cast()) != 0 {
            resources::LoadMenuW(module, menu_name as usize)
        } else {
            0
        };
        let outer_style = style & !(WS_CHILD | WS_VISIBLE);
        let mut outer = [0, 0, width as i32 * 2, height as i32 * 2];
        AdjustWindowRect(&mut outer, outer_style, (menu != 0) as i32);
        let dialog = CreateWindowExW(
            0,
            CLASS.as_ptr(),
            title,
            outer_style | (style & WS_VISIBLE),
            USEDEFAULT,
            USEDEFAULT,
            outer[2] - outer[0],
            outer[3] - outer[1],
            parent,
            menu,
            module,
            0,
        );
        if dialog == 0 {
            return 0;
        }
        SetWindowLongPtrW(dialog, DWLP_DLGPROC, procedure as isize);
        let mut first = 0;
        for _ in 0..count.min(255) {
            let made = control(&mut reader, extended, dialog);
            if first == 0 {
                first = made;
            }
        }
        if SendMessageW(dialog, WM_INITDIALOG, first as usize, param) != 0 {
            let first = GetNextDlgTabItem(dialog, 0, 0);
            if first != 0 {
                SetFocus(first);
            }
        }
        dialog
    }
}

/// Tab, the arrows, Enter, Escape and the mnemonics of a dialog; the kernel has the controls and does the rest.
fn key(dialog: isize, msg: &Msg) -> bool {
    if msg.hwnd != dialog || !matches!(msg.message, WM_KEYDOWN | WM_SYSCHAR) {
        return false;
    }
    // SAFETY: the kernel checks the handle
    unsafe { DerpDialogKey(dialog, msg.message, msg.wparam) != 0 }
}

/// The modal dialog: served until `EndDialog`, or the window or the program's message loop is to end.
unsafe fn run(module: usize, template: *const u8, parent: isize, procedure: usize, param: isize) -> isize {
    unsafe {
        // the owner of a modal dialog takes no input while it is open
        let owner = if parent != 0 && IsWindowEnabled(parent) != 0 { parent } else { 0 };
        if owner != 0 {
            EnableWindow(owner, 0);
        }
        let dialog = create(module, template, parent, procedure, param);
        if dialog == 0 {
            if owner != 0 {
                EnableWindow(owner, 1);
            }
            return -1;
        }
        ShowWindow(dialog, 5);
        while GetWindowLongPtrW(dialog, ENDED) == 0 && IsWindow(dialog) != 0 {
            match step(|msg| key(dialog, msg)) {
                Step::Served => {}
                Step::Idle => Sleep(10),
                Step::Quit => break,
            }
        }
        let result = GetWindowLongPtrW(dialog, RESULT);
        if owner != 0 {
            EnableWindow(owner, 1);
        }
        DestroyWindow(dialog);
        result
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn DialogBoxIndirectParamW(
    module: usize,
    template: *const u8,
    parent: isize,
    procedure: usize,
    param: isize,
) -> isize {
    unsafe { run(module, template, parent, procedure, param) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn DialogBoxParamW(
    module: usize,
    name: usize,
    parent: isize,
    procedure: usize,
    param: isize,
) -> isize {
    match resources::find(module, RT_DIALOG, name) {
        Some(template) => unsafe { run(module, template, parent, procedure, param) },
        None => -1,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn CreateDialogIndirectParamW(
    module: usize,
    template: *const u8,
    parent: isize,
    procedure: usize,
    param: isize,
) -> isize {
    unsafe { create(module, template, parent, procedure, param) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn CreateDialogParamW(
    module: usize,
    name: usize,
    parent: isize,
    procedure: usize,
    param: isize,
) -> isize {
    resources::find(module, RT_DIALOG, name)
        .map_or(0, |template| unsafe { create(module, template, parent, procedure, param) })
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn EndDialog(dialog: isize, result: isize) -> i32 {
    unsafe {
        SetWindowLongPtrW(dialog, RESULT, result);
        SetWindowLongPtrW(dialog, ENDED, 1);
    }
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn IsDialogMessageW(dialog: isize, msg: *const Msg) -> i32 {
    // SAFETY: the caller's message
    let msg = unsafe { &*msg };
    if msg.hwnd != dialog {
        return 0;
    }
    if !key(dialog, msg) {
        unsafe {
            crate::user32::TranslateMessage(msg);
            crate::user32::DispatchMessageW(msg);
        }
    }
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn SendDlgItemMessageW(
    dialog: isize,
    id: i32,
    message: u32,
    wparam: usize,
    lparam: isize,
) -> isize {
    unsafe { SendMessageW(GetDlgItem(dialog, id), message, wparam, lparam) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn SetDlgItemTextW(dialog: isize, id: i32, text: *const u16) -> i32 {
    unsafe { SetWindowTextW(GetDlgItem(dialog, id), text) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn GetDlgItemTextW(dialog: isize, id: i32, text: *mut u16, max: i32) -> u32 {
    unsafe { GetWindowTextW(GetDlgItem(dialog, id), text, max) as u32 }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn SetDlgItemInt(dialog: isize, id: i32, value: u32, signed: i32) -> i32 {
    let negative = signed != 0 && (value as i32) < 0;
    let mut rest = if negative { (value as i32).unsigned_abs() } else { value };
    // written from the end: ten digits, a sign and the NUL fit
    let mut text = [0u16; 12];
    let mut at = text.len() - 1;
    let mut put = |at: &mut usize, c: u8| {
        *at = at.wrapping_sub(1);
        if let Some(slot) = text.get_mut(*at) {
            *slot = c as u16;
        }
    };
    loop {
        put(&mut at, b'0' + (rest % 10) as u8);
        rest /= 10;
        if rest == 0 {
            break;
        }
    }
    if negative {
        put(&mut at, b'-');
    }
    unsafe { SetWindowTextW(GetDlgItem(dialog, id), text.as_ptr().wrapping_add(at)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn GetDlgItemInt(dialog: isize, id: i32, translated: *mut i32, signed: i32) -> u32 {
    let mut text = [0u16; 32];
    let length = unsafe { GetWindowTextW(GetDlgItem(dialog, id), text.as_mut_ptr(), 32) }.max(0) as usize;
    let text = text.get(..length).unwrap_or_default();
    let negative = signed != 0 && text.first() == Some(&(b'-' as u16));
    let digits = text.get(negative as usize..).unwrap_or_default();
    let number = digits.iter().try_fold(0u32, |sum, &c| {
        let digit = (c as u32).checked_sub(b'0' as u32).filter(|&d| d < 10)?;
        sum.checked_mul(10)?.checked_add(digit)
    });
    let number = number.filter(|&n| !digits.is_empty() && (signed == 0 || n <= i32::MAX as u32));
    if !translated.is_null() {
        unsafe { translated.write(number.is_some() as i32) };
    }
    let number = number.unwrap_or(0);
    if negative { number.wrapping_neg() } else { number }
}
