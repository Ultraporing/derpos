//! What the window is told, printed: commands, notifications, scrolling, focus and sizes.

use super::text::Line;
use super::win::*;

fn notify(notice: &ListNotice) {
    let code = notice.header.code as i32;
    let mut line = Line::new("notify ");
    line.number(notice.header.id as isize).number(code as isize);
    // the selected tab: still the old one while the change is announced
    if matches!(code, -552 | -551) {
        line.number(unsafe { SendMessageW(notice.header.from, TCM_GETCURSEL, 0, 0) });
    }
    // only a list view's structure goes on behind the header
    if notice.header.id == super::LIST as usize && !matches!(code, -7 | -8) {
        line.number(notice.item as isize);
        match code {
            -101 => line.number(notice.new_state as isize).number(notice.old_state as isize),
            -108 => line.number(notice.subitem as isize),
            _ => line.number(notice.subitem as isize),
        };
        if notice.item >= 0 && code != -108 {
            line.number(notice.param as isize);
        }
    }
    line.say();
}

/// A scroll bar was used: the program moves the position itself.
fn scroll(window: Handle, vertical: bool, wparam: usize, from: Handle) {
    let (code, at) = (wparam as u32 & 0xFFFF, (wparam as u32 >> 16) as i32);
    let (handle, bar) = if from != 0 { (from, SB_CTL) } else { (window, i32::from(vertical)) };
    let mut info = ScrollInfo { size: 28, mask: 0x17, min: 0, max: 0, page: 0, position: 0, track: 0 };
    unsafe { GetScrollInfo(handle, bar, &mut info) };
    let to = match code {
        0 => info.position - 1,
        1 => info.position + 1,
        2 => info.position - info.page as i32,
        3 => info.position + info.page as i32,
        4 | 5 => at,
        _ => info.position,
    };
    unsafe { SetScrollPos(handle, bar, to, 1) };
    // the thumb's way is told once: how far it went depends on the pointer's steps
    if code == 5 {
        return;
    }
    let mut line = Line::new(if vertical { "vscroll " } else { "hscroll " });
    line.number(isize::from(from != 0)).number(code as isize);
    if code == 4 {
        line.number(isize::from(at > 20 && info.track == at));
    }
    line.number(isize::from(unsafe { GetScrollPos(handle, bar) } == to.clamp(info.min, info.max))).say();
}

/// True if the message needs no `DefWindowProc`.
pub fn seen(window: Handle, message: u32, wparam: usize, lparam: isize) -> bool {
    match message {
        WM_COMMAND => {
            let mut line = Line::new("command ");
            line.number((wparam & 0xFFFF) as isize).number((wparam >> 16) as isize).say();
        }
        // SAFETY: the system hands a notification's structure with the message
        WM_NOTIFY => notify(unsafe { &*(lparam as *const ListNotice) }),
        WM_HSCROLL | WM_VSCROLL => scroll(window, message == WM_VSCROLL, wparam, lparam),
        WM_SETFOCUS => Line::new("window focus").say(),
        WM_KILLFOCUS => Line::new("window unfocus").say(),
        WM_ACTIVATE => {
            let mut line = Line::new("active ");
            line.number((wparam & 0xFFFF) as isize).say();
        }
        WM_SIZE => {
            let mut line = Line::new("size ");
            line.number((lparam & 0xFFFF) as isize).number(((lparam >> 16) & 0xFFFF) as isize).say();
        }
        WM_GETMINMAXINFO => {
            // SAFETY: a MINMAXINFO: five points, the last two are the smallest and the largest size
            let points = unsafe { &mut *(lparam as *mut [i32; 10]) };
            points[6..].copy_from_slice(&[420, 300, 560, 420]);
            Line::new("minmax").say();
        }
        _ => return false,
    }
    true
}
