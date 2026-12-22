//! GDI: text and simple shapes into the window's picture, with solid brushes. Colors come as `0x00BBGGRR`.

use super::api::{Call, Function, function};
use super::user::Windows;
use crate::gui::native::{self, Native};

pub(super) const API: &[Function] = &[
    function("GDI", 1, "SETBKCOLOR", 6, set_background),
    function("GDI", 2, "SETBKMODE", 4, set_mode),
    function("GDI", 9, "SETTEXTCOLOR", 6, set_text_color),
    function("GDI", 19, "LINETO", 6, line_to),
    function("GDI", 20, "MOVETO", 6, move_to),
    function("GDI", 27, "RECTANGLE", 10, rectangle),
    function("GDI", 33, "TEXTOUT", 12, text_out),
    function("GDI", 45, "SELECTOBJECT", 4, select_object),
    function("GDI", 66, "CREATESOLIDBRUSH", 4, create_brush),
    function("GDI", 69, "DELETEOBJECT", 2, one),
    function("GDI", 87, "GETSTOCKOBJECT", 2, stock_object),
    function("USER", 81, "FILLRECT", 8, fill_rect),
];

/// Stock brushes are `STOCK + n` as `GetStockObject` numbers them, the program's own `BRUSH + n`.
const STOCK: u16 = 0x0300;
const BRUSH: u16 = 0x0400;
const BRUSHES: usize = 256;
/// White, light gray, gray, dark gray, black; the hollow brush; white and black pen.
const STOCK_COLORS: [Option<u32>; 8] =
    [Some(0xFFFFFF), Some(0xC0C0C0), Some(0x808080), Some(0x404040), Some(0), None, Some(0xFFFFFF), Some(0)];

fn rgb(color: u32) -> u32 {
    (color & 0xFF) << 16 | color & 0xFF00 | color >> 16 & 0xFF
}

/// The color of a brush or pen handle; `None` draws nothing.
fn color_of(windows: &Windows, handle: u16) -> Option<u32> {
    if let Some(n) = handle.checked_sub(BRUSH) {
        return windows.brushes.get(n as usize).copied();
    }
    handle.checked_sub(STOCK).and_then(|n| STOCK_COLORS.get(n as usize).copied()).flatten()
}

/// The background of a window class: a brush, or a system color plus one.
pub(super) fn background(windows: &Windows, brush: u16) -> Option<u32> {
    match brush {
        0 => None,
        // COLOR_BACKGROUND, the window and window frame and text colors, the button face; the rest light gray
        1..=31 => Some(match brush - 1 {
            1 => 0x2A5A7A,
            4 | 5 => 0xFFFFFF,
            6 | 8 => 0,
            _ => 0xC0C0C0,
        }),
        handle => color_of(windows, handle),
    }
}

/// Draws into the window of the device context in the argument `at`.
fn draw(call: &mut Call, at: u32, act: impl FnOnce(&mut Native)) -> Option<u32> {
    let handle = call.word(at)?;
    let id = call.process.win16.as_ref()?.windows.context(handle);
    Some(id.and_then(|id| native::with(id, act)).is_some() as u32)
}

fn one(_: &mut Call) -> Option<u32> {
    Some(1)
}

fn set_text_color(call: &mut Call) -> Option<u32> {
    let color = rgb(call.long(0)?);
    draw(call, 4, |w| w.context.text = color)
}

fn set_background(call: &mut Call) -> Option<u32> {
    let color = rgb(call.long(0)?);
    draw(call, 4, |w| w.context.background = color)
}

fn set_mode(call: &mut Call) -> Option<u32> {
    let mode = call.word(0)?;
    draw(call, 2, |w| w.context.transparent = mode == 1)
}

fn point(call: &mut Call, at: u32) -> Option<i32> {
    Some(call.word(at)? as i16 as i32)
}

fn move_to(call: &mut Call) -> Option<u32> {
    let (y, x) = (point(call, 0)?, point(call, 2)?);
    draw(call, 4, |w| w.context.at = (x, y))
}

fn line_to(call: &mut Call) -> Option<u32> {
    let (y, x) = (point(call, 0)?, point(call, 2)?);
    draw(call, 4, |w| {
        if let Some(color) = w.context.pen {
            w.line(w.context.at, (x, y), color);
        }
        w.context.at = (x, y);
    })
}

fn rectangle(call: &mut Call) -> Option<u32> {
    let (bottom, right) = (point(call, 0)?, point(call, 2)?);
    let (top, left) = (point(call, 4)?, point(call, 6)?);
    draw(call, 8, |w| {
        if let Some(color) = w.context.brush {
            w.fill(left, top, right, bottom, color);
        }
        if let Some(color) = w.context.pen
            && right > left
            && bottom > top
        {
            w.fill(left, top, right, top + 1, color);
            w.fill(left, bottom - 1, right, bottom, color);
            w.fill(left, top, left + 1, bottom, color);
            w.fill(right - 1, top, right, bottom, color);
        }
    })
}

fn text_out(call: &mut Call) -> Option<u32> {
    let (count, at) = (call.word(0)?.min(512) as u32, call.far(2)?);
    let (y, x) = (point(call, 6)?, point(call, 8)?);
    let address = call.process.segment_address(at.segment, at.offset as u32, count as usize, false)?;
    // SAFETY: `count` bytes of the program's readable memory, checked
    let text = unsafe { core::slice::from_raw_parts(address as *const u8, count as usize) }.to_vec();
    draw(call, 10, |w| w.text(x, y, text.iter().map(|&b| b as char)))
}

fn fill_rect(call: &mut Call) -> Option<u32> {
    let (brush, at) = (call.word(0)?, call.far(2)?);
    let rect: [u8; 8] = call.read(at)?;
    let side = |n: usize| i16::from_le_bytes([rect[n], rect[n + 1]]) as i32;
    let color = color_of(&call.process.win16.as_ref()?.windows, brush);
    draw(call, 6, |w| {
        if let Some(color) = color {
            w.fill(side(0), side(2), side(4), side(6), color);
        }
    })
}

fn create_brush(call: &mut Call) -> Option<u32> {
    let color = rgb(call.long(0)?);
    let brushes = &mut call.process.win16.as_mut()?.windows.brushes;
    // one brush per color: a program that makes one in every paint does not run out
    let n = match brushes.iter().position(|&b| b == color) {
        Some(n) => n,
        None if brushes.len() < BRUSHES => {
            brushes.push(color);
            brushes.len() - 1
        }
        None => return Some(0),
    };
    Some((BRUSH + n as u16) as u32)
}

fn stock_object(call: &mut Call) -> Option<u32> {
    let n = call.word(0)?;
    Some(if (n as usize) < STOCK_COLORS.len() { (STOCK + n) as u32 } else { 0 })
}

/// SelectObject for brushes and pens; returns a handle that restores a stock object.
fn select_object(call: &mut Call) -> Option<u32> {
    let handle = call.word(0)?;
    let color = color_of(&call.process.win16.as_ref()?.windows, handle);
    let pen = handle == STOCK + 6 || handle == STOCK + 7;
    let done = draw(call, 2, |w| if pen { w.context.pen = color } else { w.context.brush = color })?;
    Some(if done == 0 { 0 } else { (STOCK + if pen { 7 } else { 0 }) as u32 })
}
