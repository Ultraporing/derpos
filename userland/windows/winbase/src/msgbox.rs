//! `MessageBox` and `TrackPopupMenu`: the kernel shows the box or the menu, the wait is a message loop here.

use crate::user32::{PostMessageW, Sleep, Step, WM_COMMAND, step};

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn DerpBoxOpen(text: usize, caption: usize, flags: u32, wide: u32) -> usize;
    fn DerpBoxAnswer(window: usize, flags: u32) -> usize;
    fn DerpMenuOpen(menu: isize, x: i32, y: i32, window: isize) -> u32;
    fn DerpMenuResult(window: isize) -> usize;
    fn EnableWindow(window: isize, enable: i32) -> i32;
    fn IsWindowEnabled(window: isize) -> i32;
    #[cfg_attr(target_arch = "x86", link_name = "SetWindowLongW")]
    fn SetWindowLongPtrW(window: isize, index: i32, value: isize) -> isize;
}

/// `DerpBoxOpen` answered at once: there is no desktop.
const UNASKED: usize = 1 << 31;

const GWLP_HWNDPARENT: i32 = -8;

fn message_box(owner: isize, text: usize, caption: usize, flags: u32, wide: u32) -> i32 {
    // SAFETY: the kernel checks the pointers
    let window = unsafe { DerpBoxOpen(text, caption, flags, wide) };
    if window & UNASKED != 0 {
        return (window & !UNASKED) as i32;
    }
    // the owner takes no input while the box is open, and the box stays above it
    // SAFETY: the kernel checks the handles
    let disable = owner != 0 && unsafe { IsWindowEnabled(owner) } != 0;
    if disable {
        unsafe {
            EnableWindow(owner, 0);
            SetWindowLongPtrW(window as isize, GWLP_HWNDPARENT, owner);
        }
    }
    loop {
        // SAFETY: plain calls
        let answer = unsafe { DerpBoxAnswer(window, flags) };
        if answer != 0 {
            if disable {
                unsafe { EnableWindow(owner, 1) };
            }
            return answer as i32;
        }
        if !matches!(step(|_| false), Step::Served) {
            unsafe { Sleep(10) };
        }
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn MessageBoxA(owner: isize, text: usize, caption: usize, flags: u32) -> i32 {
    message_box(owner, text, caption, flags, 0)
}

#[unsafe(no_mangle)]
pub extern "system" fn MessageBoxW(owner: isize, text: usize, caption: usize, flags: u32) -> i32 {
    message_box(owner, text, caption, flags, 1)
}

#[unsafe(no_mangle)]
pub extern "system" fn MessageBoxExA(owner: isize, text: usize, caption: usize, flags: u32, _lang: u16) -> i32 {
    message_box(owner, text, caption, flags, 0)
}

#[unsafe(no_mangle)]
pub extern "system" fn MessageBoxExW(owner: isize, text: usize, caption: usize, flags: u32, _lang: u16) -> i32 {
    message_box(owner, text, caption, flags, 1)
}

const TPM_NONOTIFY: u32 = 0x80;
const TPM_RETURNCMD: u32 = 0x100;

/// Shows a popup menu at a place of the screen and waits until it is closed.
fn track(menu: isize, flags: u32, x: i32, y: i32, window: isize) -> i32 {
    // SAFETY: the kernel checks the handles
    if unsafe { DerpMenuOpen(menu, x, y, window) } == 0 {
        return 0;
    }
    let chosen = loop {
        let result = unsafe { DerpMenuResult(window) };
        if result != usize::MAX {
            break result;
        }
        if !matches!(step(|_| false), Step::Served) {
            unsafe { Sleep(10) };
        }
    };
    if flags & TPM_RETURNCMD != 0 {
        return chosen as i32;
    }
    if chosen != 0 && flags & TPM_NONOTIFY == 0 {
        unsafe { PostMessageW(window, WM_COMMAND, chosen & 0xFFFF, 0) };
    }
    1
}

#[unsafe(no_mangle)]
pub extern "system" fn TrackPopupMenu(
    menu: isize,
    flags: u32,
    x: i32,
    y: i32,
    _reserved: i32,
    window: isize,
    _rect: usize,
) -> i32 {
    track(menu, flags, x, y, window)
}

#[unsafe(no_mangle)]
pub extern "system" fn TrackPopupMenuEx(menu: isize, flags: u32, x: i32, y: i32, window: isize, _tpm: usize) -> i32 {
    track(menu, flags, x, y, window)
}
