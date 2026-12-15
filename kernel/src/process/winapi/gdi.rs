//! Drawing: device contexts, brushes and text.

use super::*;
use crate::gui::native::near;

pub(super) fn call(p: &mut Process, rsp: u64, name: &str, a: [u64; 4]) -> Done {
    let none = Done::Return(0);
    match name {
        // BeginPaint(window, &PAINTSTRUCT): erases with the class background; the structure holds the context and the area
        "BeginPaint" => {
            let Some(id) = window_of(p, a[0]) else { return none };
            let Some((width, height)) = crate::gui::native::with(id, |w| {
                w.paint = false;
                if let Some(color) = w.background {
                    let (width, height) = (w.width, w.height);
                    w.fill(0, 0, width, height, color);
                }
                (w.width, w.height)
            }) else {
                return none;
            };
            if p.accessible(a[1], 72, true) {
                let mut data = [0u8; 72];
                data[0..8].copy_from_slice(&(DC_BASE + id as u64).to_le_bytes());
                data[8..12].copy_from_slice(&1u32.to_le_bytes());
                data[20..24].copy_from_slice(&width.to_le_bytes());
                data[24..28].copy_from_slice(&height.to_le_bytes());
                unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), a[1] as *mut u8, 72) }
            }
            Done::Return(DC_BASE + id as u64)
        }
        "EndPaint" | "ReleaseDC" | "DeleteObject" => Done::Return(1),
        "GetDC" => Done::Return(window_of(p, a[0]).map_or(0, |id| DC_BASE + id as u64)),
        "TextOutW" | "TextOutA" => {
            // TextOut(context, x, y, text, length)
            let length = p.stack_argument(rsp, 0) as i32;
            let (Some(id), Some(text)) = (context_of(p, a[0]), p.text_of(a[3], length, name == "TextOutW")) else {
                return none;
            };
            crate::gui::native::with(id, |w| w.text(a[1] as i32, a[2] as i32, text.chars()));
            Done::Return(1)
        }
        "SetTextColor" | "SetBkColor" => {
            let Some(id) = context_of(p, a[0]) else { return none };
            let new = rgb(a[1] as u32);
            let old = crate::gui::native::with(id, |w| {
                core::mem::replace(
                    if name == "SetTextColor" { &mut w.context.text } else { &mut w.context.background },
                    new,
                )
            });
            Done::Return(old.map_or(0, rgb) as u64)
        }
        "SetBkMode" => {
            let Some(id) = context_of(p, a[0]) else { return none };
            let old = crate::gui::native::with(id, |w| core::mem::replace(&mut w.context.transparent, a[1] == 1));
            Done::Return(if old == Some(true) { 1 } else { 2 })
        }
        // FillRect(context, &rect, brush): the brush is a handle, or a system color index plus 1
        "FillRect" => {
            let Some(id) = context_of(p, a[0]) else { return none };
            let rect = [
                p.peek32(a[1]) as i32,
                p.peek32(a[1].wrapping_add(4)) as i32,
                p.peek32(a[1].wrapping_add(8)) as i32,
                p.peek32(a[1].wrapping_add(12)) as i32,
            ];
            let color = match a[2] {
                1..=31 => Some(system_color(a[2] as u32 - 1)),
                handle => {
                    handle.checked_sub(OBJECT_BASE).and_then(|n| p.winx.objects.get(n as usize)).and_then(|o| o.1)
                }
            };
            if let Some(color) = color {
                crate::gui::native::with(id, |w| w.fill(rect[0], rect[1], rect[2], rect[3], color));
            }
            Done::Return(1)
        }
        // Rectangle(context, left, top, right, bottom): filled with the brush, outlined with the pen
        "Rectangle" => {
            let (left, top) = (near(a[1] as i32), near(a[2] as i32));
            let (right, bottom) = (near(a[3] as i32), near(p.stack_argument(rsp, 0) as i32));
            let Some(id) = context_of(p, a[0]) else { return none };
            crate::gui::native::with(id, |w| {
                let context = w.context;
                if let Some(color) = context.brush {
                    w.fill(left, top, right, bottom, color);
                }
                if let Some(color) = context.pen {
                    w.line((left, top), (right - 1, top), color);
                    w.line((right - 1, top), (right - 1, bottom - 1), color);
                    w.line((right - 1, bottom - 1), (left, bottom - 1), color);
                    w.line((left, bottom - 1), (left, top), color);
                }
            });
            Done::Return(1)
        }
        "MoveToEx" => {
            let Some(id) = context_of(p, a[0]) else { return none };
            let old =
                crate::gui::native::with(id, |w| core::mem::replace(&mut w.context.at, (a[1] as i32, a[2] as i32)));
            if let (Some(old), true) = (old, p.accessible(a[3], 8, true)) {
                unsafe {
                    (a[3] as *mut i32).write_unaligned(old.0);
                    (a[3] as *mut i32).add(1).write_unaligned(old.1);
                }
            }
            Done::Return(1)
        }
        "LineTo" => {
            let Some(id) = context_of(p, a[0]) else { return none };
            crate::gui::native::with(id, |w| {
                let (from, color) = (w.context.at, w.context.pen);
                if let Some(color) = color {
                    w.line(from, (a[1] as i32, a[2] as i32), color);
                }
                w.context.at = (a[1] as i32, a[2] as i32);
            });
            Done::Return(1)
        }
        "StretchDIBits" => blit::stretch(p, rsp, a),
        "SetPixel" => {
            let Some(id) = context_of(p, a[0]) else { return none };
            crate::gui::native::with(id, |w| w.pixel(a[1] as i32, a[2] as i32, rgb(a[3] as u32)));
            Done::Return(a[3] & 0xFF_FFFF)
        }
        // DrawTextW(context, text, length, &rect, format): one line; DT_CENTER (1), DT_RIGHT (2), DT_VCENTER (4)
        "DrawTextW" => {
            let format = p.stack_argument(rsp, 0) as u32;
            let (Some(id), Some(text)) = (context_of(p, a[0]), p.text_of(a[1], a[2] as i32, true)) else { return none };
            let rect = [
                p.peek32(a[3]) as i32,
                p.peek32(a[3].wrapping_add(4)) as i32,
                p.peek32(a[3].wrapping_add(8)) as i32,
                p.peek32(a[3].wrapping_add(12)) as i32,
            ]
            .map(near);
            let line: String = text.chars().take_while(|&c| c != '\n' && c != '\r').collect();
            let columns = crate::gui::native::columns(line.chars());
            let x = if format & 1 != 0 {
                rect[0] + (rect[2] - rect[0] - columns * 8) / 2
            } else if format & 2 != 0 {
                rect[2] - columns * 8
            } else {
                rect[0]
            };
            let y = if format & 4 != 0 { rect[1] + (rect[3] - rect[1] - 16) / 2 } else { rect[1] };
            crate::gui::native::with(id, |w| w.text(x, y, line.chars()));
            Done::Return(16)
        }
        // GetTextExtentPoint32W(context, text, length, &size)
        "GetTextExtentPoint32W" => {
            let Some(text) = p.text_of(a[1], a[2] as i32, true) else { return none };
            if p.accessible(a[3], 8, true) {
                unsafe {
                    (a[3] as *mut i32).write_unaligned(crate::gui::native::columns(text.chars()) * 8);
                    (a[3] as *mut i32).add(1).write_unaligned(16);
                }
            }
            Done::Return(1)
        }
        "GetStockObject" => {
            // WHITE_BRUSH 0, LTGRAY 1, GRAY 2, DKGRAY 3, BLACK 4, NULL 5; pens: WHITE 6, BLACK 7, NULL 8
            Done::Return(match a[0] {
                0 => 0x7180_0000,
                1 => 0x7180_0001,
                2 => 0x7180_0002,
                3 => 0x7180_0003,
                4 => 0x7180_0004,
                5 => 0x7180_0005,
                6 => 0x7180_0006,
                7 => 0x7180_0007,
                8 => 0x7180_0008,
                _ => 0x7200_0001, // fonts and the rest
            })
        }
        "CreateSolidBrush" | "CreatePen" => {
            let color = rgb(if name == "CreatePen" { a[2] as u32 } else { a[0] as u32 });
            let null = name == "CreatePen" && a[0] == 5;
            if p.winx.objects.len() >= KEPT_OBJECTS {
                return none;
            }
            p.winx.objects.push((if name == "CreatePen" { 2 } else { 1 }, if null { None } else { Some(color) }));
            Done::Return(OBJECT_BASE + p.winx.objects.len() as u64 - 1)
        }
        "SelectObject" => {
            let Some(id) = context_of(p, a[0]) else { return none };
            // (kind, color) of the object: stock objects first
            let object = match a[1] {
                0x7180_0000 => Some((1, Some(0xFFFFFF))),
                0x7180_0001 => Some((1, Some(0xC0C0C0))),
                0x7180_0002 => Some((1, Some(0x808080))),
                0x7180_0003 => Some((1, Some(0x404040))),
                0x7180_0004 => Some((1, Some(0))),
                0x7180_0005 => Some((1, None)),
                0x7180_0006 => Some((2, Some(0xFFFFFF))),
                0x7180_0007 => Some((2, Some(0))),
                0x7180_0008 => Some((2, None)),
                handle => handle.checked_sub(OBJECT_BASE).and_then(|n| p.winx.objects.get(n as usize)).copied(),
            };
            crate::gui::native::with(id, |w| match object {
                Some((1, color)) => w.context.brush = color,
                Some((2, color)) => w.context.pen = color,
                _ => {}
            });
            Done::Return(0x7180_0000)
        }
        "GetSysColor" => Done::Return({
            let c = system_color(a[0] as u32);
            ((c & 0xFF) << 16 | (c & 0xFF00) | (c >> 16 & 0xFF)) as u64
        }),
        "GetSysColorBrush" => Done::Return(a[0].wrapping_add(1)),
        _ => Done::Next,
    }
}
