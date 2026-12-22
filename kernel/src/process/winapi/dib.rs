//! The pixels of bitmaps in the program's formats: `GetDIBits`, `SetDIBits`, `CreateBitmap` and `GetObject`.
//! Sizes are bounded by the bitmap's own (at most 4096 each way), and every buffer of the program is checked before
//! a byte of it is touched.

use super::memdc::{index, new_bitmap};
use super::*;
use crate::gui::native;

/// The format a program's buffer has: bits per pixel (24 or 32), first row on top, bytes of a row.
struct Format {
    depth: u32,
    top_down: bool,
    stride: u64,
}

/// What is known of a bitmap: size, depth, DIB memory and row order, the context it is selected into.
#[derive(Clone, Copy)]
struct Shape {
    slot: usize,
    width: i32,
    height: i32,
    depth: u8,
    dib: u64,
    top_down: bool,
    selected: u32,
}

fn shape(p: &Process, handle: u64) -> Option<Shape> {
    let slot = index(handle)?;
    let b = p.winx.bitmaps.get(slot)?.as_ref()?;
    let (width, height, depth) = (b.width, b.height, b.depth);
    Some(Shape { slot, width, height, depth, dib: b.dib, top_down: b.top_down, selected: b.selected })
}

/// The `BITMAPINFOHEADER` at `info`: an uncompressed format this kernel converts, of the bitmap's width.
fn format(p: &mut Process, info: u64, shape: Shape) -> Option<Format> {
    if !p.accessible(info, 40, false) {
        return None;
    }
    let (width, height) = (p.peek32(info + 4) as i32, p.peek32(info + 8) as i32);
    let (depth, compression) = (p.peek32(info + 14) & 0xFFFF, p.peek32(info + 16));
    if width != shape.width || height == 0 || !matches!(depth, 24 | 32) || compression != 0 {
        return None;
    }
    let stride = (width as u64 * depth as u64).div_ceil(32) * 4;
    Some(Format { depth, top_down: height < 0, stride })
}

/// Row `y` (from the top) of the bitmap, wherever its pixels are.
fn read_row(p: &mut Process, shape: Shape, y: i32, row: &mut [u32]) -> bool {
    let start = y as usize * shape.width as usize;
    if shape.dib != 0 {
        let line = if shape.top_down { y } else { shape.height - 1 - y };
        let from = shape.dib + line as u64 * shape.width as u64 * 4;
        if !p.accessible(from, row.len() as u64 * 4, false) {
            return false;
        }
        // SAFETY: the program's own memory, checked readable just now
        unsafe { core::ptr::copy_nonoverlapping(from as *const u8, row.as_mut_ptr() as *mut u8, row.len() * 4) };
        return true;
    }
    let copy = |pixels: &[u32], row: &mut [u32]| {
        pixels.get(start..start + row.len()).map(|from| row.copy_from_slice(from)).is_some()
    };
    match shape.selected {
        0 => p.winx.bitmaps[shape.slot].as_ref().is_some_and(|b| copy(&b.pixels, row)),
        context => native::peek(context, |w| copy(&w.pixels, row)) == Some(true),
    }
}

fn write_row(p: &mut Process, shape: Shape, y: i32, row: &[u32]) -> bool {
    let start = y as usize * shape.width as usize;
    if shape.dib != 0 {
        let line = if shape.top_down { y } else { shape.height - 1 - y };
        let to = shape.dib + line as u64 * shape.width as u64 * 4;
        if !p.accessible(to, row.len() as u64 * 4, true) {
            return false;
        }
        // SAFETY: the program's own memory, checked writable just now
        unsafe { core::ptr::copy_nonoverlapping(row.as_ptr() as *const u8, to as *mut u8, row.len() * 4) };
        return true;
    }
    let copy =
        |pixels: &mut [u32]| pixels.get_mut(start..start + row.len()).map(|to| to.copy_from_slice(row)).is_some();
    match shape.selected {
        0 => p.winx.bitmaps[shape.slot].as_mut().is_some_and(|b| copy(&mut b.pixels)),
        context => native::with(context, |w| copy(&mut w.pixels)) == Some(true),
    }
}

/// `GetDIBits` and `SetDIBits(context, bitmap, first line, lines, bits, &info, usage)`: scan lines count from the
/// bottom of a bottom-up buffer. Answers the lines done.
fn transfer(p: &mut Process, rsp: u64, a: [u64; 4], get: bool) -> u64 {
    let [bits, info, usage] = core::array::from_fn(|n| p.stack_argument(rsp, n as u64));
    let Some(shape) = shape(p, a[1]) else { return 0 };
    if usage as u32 != 0 {
        return 0; // palette indexes are not kept
    }
    if get && bits == 0 {
        return describe(p, info, shape);
    }
    let Some(format) = format(p, info, shape) else { return 0 };
    let (first, lines) = (a[2] as u32, a[3] as u32);
    let lines = lines.min((shape.height as u32).saturating_sub(first));
    if lines == 0 || !p.accessible(bits, format.stride * lines as u64, get) {
        return 0;
    }
    let width = shape.width as usize;
    let (mut row, mut bytes) = (alloc::vec![0u32; width], alloc::vec![0u8; format.stride as usize]);
    let size = format.depth as usize / 8;
    for n in 0..lines {
        let line = (first + n) as i32;
        let y = if format.top_down { line } else { shape.height - 1 - line };
        let at = bits + n as u64 * format.stride;
        if get {
            if !read_row(p, shape, y, &mut row) {
                return n as u64;
            }
            for (pixel, out) in row.iter().zip(bytes.chunks_mut(size)) {
                out[..3].copy_from_slice(&pixel.to_le_bytes()[..3]);
            }
            let _ = p.copy_in(at, &bytes, true, false);
        } else {
            // SAFETY: inside the buffer checked readable above
            unsafe { core::ptr::copy_nonoverlapping(at as *const u8, bytes.as_mut_ptr(), bytes.len()) };
            for (pixel, from) in row.iter_mut().zip(bytes.chunks(size)) {
                *pixel = u32::from_le_bytes([from[0], from[1], from[2], 0]);
            }
            if !write_row(p, shape, y, &row) {
                return n as u64;
            }
        }
    }
    lines as u64
}

/// `GetDIBits` without a buffer: fills in the header for the bitmap.
fn describe(p: &mut Process, info: u64, shape: Shape) -> u64 {
    if !p.accessible(info, 40, true) || p.peek32(info) < 40 {
        return 0;
    }
    let asked = p.peek32(info + 14) & 0xFFFF;
    let depth = if asked == 0 { 32 } else { asked };
    let image = (shape.width as u64 * depth as u64).div_ceil(32) * 4 * shape.height as u64;
    p.store_dword(info + 4, shape.width as u32);
    p.store_dword(info + 8, shape.height as u32);
    p.store_dword(info + 12, 1 | depth << 16);
    p.store_dword(info + 20, image as u32);
    1
}

/// `CreateBitmap(width, height, planes, bits per pixel, bits)`: 32 bit or monochrome, rows of whole words.
fn create(p: &mut Process, [width, height, planes, depth]: [u64; 4], bits: u64) -> u64 {
    let (width, height, depth) = (width as i32, height as i32, depth as u32);
    if planes as u32 != 1 || !matches!(depth, 1 | 32) {
        return 0;
    }
    let handle = new_bitmap(p, width, height);
    let Some(mut shape) = shape(p, handle) else { return 0 };
    if let Some(Some(b)) = p.winx.bitmaps.get_mut(shape.slot) {
        b.depth = depth as u8;
        shape.depth = depth as u8;
    }
    let stride = (width as u64 * depth as u64).div_ceil(16) * 2;
    if bits == 0 || !p.accessible(bits, stride * height as u64, false) {
        return handle;
    }
    let mut row = alloc::vec![0u32; width as usize];
    let mut bytes = alloc::vec![0u8; stride as usize];
    for y in 0..height {
        // SAFETY: inside the buffer checked readable above
        unsafe {
            let from = (bits + y as u64 * stride) as *const u8;
            core::ptr::copy_nonoverlapping(from, bytes.as_mut_ptr(), bytes.len())
        };
        for (x, pixel) in row.iter_mut().enumerate() {
            *pixel = if depth == 32 {
                u32::from_le_bytes([bytes[x * 4], bytes[x * 4 + 1], bytes[x * 4 + 2], 0])
            } else if bytes[x / 8] & 0x80 >> (x % 8) != 0 {
                0xFF_FFFF
            } else {
                0
            };
        }
        write_row(p, shape, y, &row);
    }
    handle
}

/// `GetObjectW(object, size, out)` of a bitmap: the `BITMAP` structure.
fn object(p: &mut Process, [handle, size, out, _]: [u64; 4]) -> u64 {
    let Some(shape) = shape(p, handle) else { return 0 };
    if out == 0 {
        return 32;
    }
    if (size as i32) < 32 || !p.accessible(out, 32, true) {
        return 0;
    }
    let row = (shape.width as u64 * shape.depth as u64).div_ceil(16) * 2;
    let mut data = [0u8; 32];
    for (i, v) in [0, shape.width, shape.height, row as i32].iter().enumerate() {
        data[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
    }
    data[16..18].copy_from_slice(&1u16.to_le_bytes());
    data[18..20].copy_from_slice(&(shape.depth as u16).to_le_bytes());
    data[24..32].copy_from_slice(&shape.dib.to_le_bytes());
    if p.copy_in(out, &data, true, false).is_ok() { 32 } else { 0 }
}

pub(super) fn call(p: &mut Process, rsp: u64, name: &str, a: [u64; 4]) -> Done {
    Done::Return(match name {
        "GetDIBits" => transfer(p, rsp, a, true),
        "SetDIBits" => transfer(p, rsp, a, false),
        "CreateBitmap" => {
            let bits = p.stack_argument(rsp, 0);
            create(p, a, bits)
        }
        "GetObjectW" => object(p, a),
        _ => return Done::Next,
    })
}
