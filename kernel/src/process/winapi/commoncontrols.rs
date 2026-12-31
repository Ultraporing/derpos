//! The messages of combo boxes, progress bars and status bars (gui/native_common.rs), which of the other common
//! controls a message is for (tabcalls.rs, listcalls.rs), and `InitCommonControls`.

use super::*;
use crate::gui::native_children as children;
use crate::gui::native_common::{self as common, COMBO, PARTS, PROGRESS, STATUS};
use crate::gui::native_listview::LISTVIEW;
use crate::gui::native_tabs::TAB;

const CB_ERR: u64 = u64::MAX;

fn combo(p: &mut Process, handle: u64, message: u32, wparam: u64, lparam: u64) -> u64 {
    let row = wparam as u32 as usize;
    match message {
        // CB_ADDSTRING, CB_INSERTSTRING (at -1: the end)
        0x143 | 0x14A => {
            let Some(text) = p.wide(lparam, 128) else { return CB_ERR };
            let at = if message == 0x143 || wparam as u32 == u32::MAX { usize::MAX } else { row };
            common::combo_insert(handle, at, text)
        }
        // CB_GETLBTEXT, CB_GETLBTEXTLEN
        0x148 | 0x149 => {
            let Some(text) = children::list_text(handle, row) else { return CB_ERR };
            let units = text.encode_utf16().count() as u64;
            if message == 0x148 {
                p.put_wide(lparam, units + 1, &text);
            }
            units
        }
        // CB_FINDSTRING, CB_SELECTSTRING, CB_FINDSTRINGEXACT: after `row`, round the end
        0x14C | 0x14D | 0x158 => {
            let Some(wanted) = p.wide(lparam, 128) else { return CB_ERR };
            find(handle, wparam as u32, &wanted.to_lowercase(), message)
        }
        0x14F => {
            common::show_dropdown(handle, wparam != 0);
            1
        }
        _ => common::control(handle, |child| {
            let chosen = |selected: Option<usize>| selected.map_or(CB_ERR, |at| at as u64);
            match message {
                // CB_DELETESTRING: the items left
                0x144 if row < child.items.len() => {
                    child.items.remove(row);
                    child.selected = child.selected.filter(|&s| s != row).map(|s| s - usize::from(s > row));
                    child.top = child.top.min(child.items.len().saturating_sub(1));
                    child.items.len() as u64
                }
                0x144 => CB_ERR,
                0x146 => child.items.len() as u64,
                0x147 => chosen(child.selected),
                // CB_RESETCONTENT
                0x14B => {
                    child.items.clear();
                    (child.selected, child.top) = (None, 0);
                    child.text.clear();
                    0
                }
                // CB_SETCURSEL: -1 or a row that is not there chooses nothing
                0x14E => {
                    child.selected = Some(row).filter(|&at| at < child.items.len());
                    if child.common.editable {
                        child.text = child.selected.map_or(String::new(), |at| child.items[at].clone());
                    }
                    chosen(child.selected)
                }
                // CB_SHOWDROPDOWN, CB_GETDROPPEDSTATE
                0x157 => child.common.dropped as u64,
                // CB_LIMITTEXT
                0x141 => {
                    child.common.limit = row;
                    1
                }
                _ => 0,
            }
        })
        .unwrap_or(0),
    }
}

fn find(handle: u64, after: u32, wanted: &str, message: u32) -> u64 {
    common::control(handle, |child| {
        let count = child.items.len();
        let first = if after == u32::MAX { 0 } else { after as usize % count.max(1) + 1 };
        let matches = |at: usize| {
            let item = child.items[at].to_lowercase();
            if message == 0x158 { item == wanted } else { item.starts_with(wanted) }
        };
        let Some(at) = (0..count).map(|n| (first + n) % count).find(|&at| matches(at)) else { return CB_ERR };
        if message == 0x14D {
            child.selected = Some(at);
            if child.common.editable {
                child.text = child.items[at].clone();
            }
        }
        at as u64
    })
    .unwrap_or(CB_ERR)
}

fn progress(p: &mut Process, handle: u64, message: u32, wparam: u64, lparam: u64) -> u64 {
    let low_high = |low: i32, high: i32| u64::from(low as u16) | u64::from(high as u16) << 16;
    let range = |low: i32, high: i32| {
        common::control(handle, |child| {
            let c = &mut child.common;
            let before = low_high(c.low, c.high);
            (c.low, c.high) = (low, high);
            c.position = c.position.clamp(low, high.max(low));
            before
        })
        .unwrap_or(0)
    };
    match message {
        // PBM_SETRANGE, PBM_SETRANGE32
        0x401 => range((lparam as u16).into(), ((lparam >> 16) as u16).into()),
        0x406 => range(wparam as i32, lparam as i32),
        // PBM_SETPOS, PBM_DELTAPOS
        0x402 => common::set_position(handle, |_| i64::from(wparam as i32)),
        0x403 => common::set_position(handle, |c| i64::from(c.position) + i64::from(wparam as i32)),
        // PBM_SETSTEP
        0x404 => {
            common::control(handle, |child| core::mem::replace(&mut child.common.step, wparam as i32) as u32 as u64)
                .unwrap_or(0)
        }
        // PBM_STEPIT: past the end it starts again
        0x405 => common::set_position(handle, |c| {
            let span = i64::from(c.high) - i64::from(c.low);
            let next = i64::from(c.position) + i64::from(c.step);
            if span > 0 && next > i64::from(c.high) {
                i64::from(c.low) + (next - i64::from(c.low)) % span
            } else {
                next
            }
        }),
        // PBM_GETRANGE (the low end if wparam, else the high one), PBM_GETPOS
        0x407 => {
            let Some((low, high)) = common::control(handle, |c| (c.common.low, c.common.high)) else { return 0 };
            // the whole range as a PBRANGE, if the program brings one
            if lparam != 0 {
                p.store_dword(lparam, low as u32);
                p.store_dword(lparam.wrapping_add(4), high as u32);
            }
            (if wparam != 0 { low } else { high }) as u32 as u64
        }
        0x408 => common::control(handle, |child| child.common.position as u32 as u64).unwrap_or(0),
        _ => 0,
    }
}

fn status(p: &mut Process, handle: u64, message: u32, wparam: u64, lparam: u64) -> u64 {
    // the low byte is the part, the rest how it is drawn
    let part = (wparam & 0xFF) as usize;
    match message {
        // SB_SETPARTS(count, right edges)
        0x404 => {
            let count = wparam as u32 as usize;
            if count == 0 || count > PARTS || !p.accessible(lparam, count as u64 * 4, false) {
                return 0;
            }
            let parts = (0..count as u64).map(|n| p.peek32(lparam + n * 4) as i32).collect();
            common::control(handle, |child| child.common.parts = parts).map_or(0, |()| 1)
        }
        // SB_SETTEXTW
        0x40B => {
            let text = if lparam == 0 { Some(String::new()) } else { p.wide(lparam, 128) };
            text.is_some_and(|text| common::set_part_text(handle, part, text)) as u64
        }
        // SB_GETTEXTLENGTHW, SB_GETTEXTW: the program asks for the length first and brings the room
        0x40C | 0x40D => {
            let text = children::list_text(handle, part).unwrap_or_default();
            let units = text.encode_utf16().count() as u64;
            if message == 0x40D {
                p.put_wide(lparam, units + 1, &text);
            }
            units
        }
        _ => 0,
    }
}

/// A message to one of these controls; None if it is another control or a message every control has.
pub(super) fn message(p: &mut Process, handle: u64, message: u32, wparam: u64, lparam: u64) -> Option<u64> {
    match common::control(handle, |child| child.kind)? {
        COMBO if (0x140..=0x164).contains(&message) => Some(combo(p, handle, message, wparam, lparam)),
        PROGRESS if (0x401..=0x40A).contains(&message) => Some(progress(p, handle, message, wparam, lparam)),
        STATUS if (0x401..=0x410).contains(&message) => Some(status(p, handle, message, wparam, lparam)),
        TAB if (0x1300..=0x13FF).contains(&message) => {
            Some(super::tabcalls::message(p, handle, message, wparam, lparam))
        }
        LISTVIEW if (0x1000..=0x10FF).contains(&message) => {
            Some(super::listcalls::message(p, handle, message, wparam, lparam))
        }
        _ => None,
    }
}

pub(super) fn call(_p: &mut Process, _rsp: u64, name: &str, _a: [u64; 4]) -> Done {
    match name {
        // the classes are always there
        "InitCommonControls" | "InitCommonControlsEx" => Done::Return(1),
        _ => Done::Next,
    }
}
