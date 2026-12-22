//! Drawing: device contexts, brushes and text.

use super::memdc;
use super::*;
use crate::gui::native::near;

/// The rectangle (right and bottom excluded) around two points, both included.
fn span(a: (i32, i32), b: (i32, i32)) -> (i32, i32, i32, i32) {
    (a.0.min(b.0), a.1.min(b.1), a.0.max(b.0).saturating_add(1), a.1.max(b.1).saturating_add(1))
}

/// What a line of text in the 8x16 font covers.
fn text_area(x: i32, y: i32, text: &str) -> (i32, i32, i32, i32) {
    let (x, y) = (near(x), near(y));
    (x, y, x + crate::gui::native::columns(text.chars()) * 8, y + 16)
}

pub(super) fn call(p: &mut Process, rsp: u64, name: &str, a: [u64; 4]) -> Done {
    let none = Done::Return(0);
    match name {
        // BeginPaint(window, &PAINTSTRUCT): erases with the class background; the structure holds the context and the area
        "BeginPaint" => {
            let Some(id) = window_of(p, a[0]) else { return none };
            let Some((width, height, erase, wndproc, filled)) = crate::gui::native::with(id, |w| {
                w.paint = false;
                (w.width, w.height, core::mem::take(&mut w.erase), w.wndproc, w.background.is_some())
            }) else {
                return none;
            };
            let dc = DC_BASE + id as u64;
            if p.accessible(a[1], 72, true) {
                let mut data = [0u8; 72];
                data[0..8].copy_from_slice(&dc.to_le_bytes());
                data[8..12].copy_from_slice(&u32::from(erase && !filled).to_le_bytes());
                data[20..24].copy_from_slice(&width.to_le_bytes());
                data[24..28].copy_from_slice(&height.to_le_bytes());
                unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), a[1] as *mut u8, 72) }
            }
            // the window procedure erases the background (DefWindowProc fills it with the class brush)
            match erase && wndproc != 0 {
                true => p.call_chain(rsp, &[(wndproc, [a[0], 0x14, dc, 0])], Some(dc)),
                false => Done::Return(dc),
            }
        }
        "EndPaint" | "ReleaseDC" | "DeleteObject" | "GdiFlush" => Done::Return(1),
        // GetDC(0) is the screen: good for making compatible contexts and bitmaps, nothing is drawn on it
        "GetDC" if a[0] == 0 => Done::Return(DC_BASE),
        "GetDC" => Done::Return(window_of(p, a[0]).map_or(0, |id| DC_BASE + id as u64)),
        "TextOutW" | "TextOutA" => {
            // TextOut(context, x, y, text, length)
            let length = p.stack_argument(rsp, 0) as i32;
            let (Some(id), Some(text)) = (context_of(p, a[0]), p.text_of(a[3], length, name == "TextOutW")) else {
                return none;
            };
            let (x, y) = (a[1] as i32, a[2] as i32);
            memdc::draw(p, id, text_area(x, y, &text), |w| w.text(x, y, text.chars()));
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
                let [left, top, right, bottom] = rect;
                memdc::draw(p, id, (left, top, right, bottom), |w| w.fill(left, top, right, bottom, color));
            }
            Done::Return(1)
        }
        // Rectangle(context, left, top, right, bottom): filled with the brush, outlined with the pen
        "Rectangle" => {
            let (left, top) = (near(a[1] as i32), near(a[2] as i32));
            let (right, bottom) = (near(a[3] as i32), near(p.stack_argument(rsp, 0) as i32));
            let Some(id) = context_of(p, a[0]) else { return none };
            let area = span((left, top), (right - 1, bottom - 1));
            memdc::draw(p, id, area, |w| {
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
            let to = (a[1] as i32, a[2] as i32);
            let Some(from) = crate::gui::native::peek(id, |w| w.context.at) else { return none };
            memdc::draw(p, id, span((near(from.0), near(from.1)), (near(to.0), near(to.1))), |w| {
                if let Some(color) = w.context.pen {
                    w.line(from, to, color);
                }
                w.context.at = to;
            });
            Done::Return(1)
        }
        "StretchDIBits" => blit::stretch(p, rsp, a),
        "SetPixel" => {
            let Some(id) = context_of(p, a[0]) else { return none };
            let (x, y) = (a[1] as i32, a[2] as i32);
            memdc::draw(p, id, span((x, y), (x, y)), |w| w.pixel(x, y, rgb(a[3] as u32)));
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
            memdc::draw(p, id, text_area(x, y, &line), |w| w.text(x, y, line.chars()));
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
        // GetTextMetricsW(context, &metrics): the one font is 8x16
        "GetTextMetricsW" => {
            if context_of(p, a[0]).is_none() || !p.accessible(a[1], 60, true) {
                return none;
            }
            let mut data = [0u8; 60];
            // height, ascent, descent, leading twice, average and widest character, weight, overhang, resolution
            for (i, v) in [16i32, 13, 3, 0, 0, 8, 16, 400, 0, 96, 96].iter().enumerate() {
                data[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
            }
            // first, last, default and break character; fixed pitch (bit 0 clear)
            for (i, c) in [32u16, 0xFFFD, 63, 32].iter().enumerate() {
                data[44 + i * 2..46 + i * 2].copy_from_slice(&c.to_le_bytes());
            }
            data[55] = 0x30;
            let _ = p.copy_in(a[1], &data, true, false);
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
