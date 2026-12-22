//! Memory device contexts and bitmaps: the surface a program draws a picture into before it shows it
//! (`CreateCompatibleDC`, `CreateCompatibleBitmap`, `CreateDIBSection`, `BitBlt`, `StretchBlt`, `PatBlt`).
//! A memory context is a hidden surface of the desktop's window table, so every drawing function works on it as
//! on a window. The program's handles are indexes into tables of the kernel; sizes, counts and memory are bounded,
//! and the pixels written never leave the surface the program owns.

use super::*;
use crate::gui::native;

/// Bitmap handles lie from here (the slot is added); the stock 1x1 bitmap of a new memory context has its own.
const BITMAP_BASE: u64 = 0x7300_0000;
const STOCK_BITMAP: u64 = 0x7200_0002;
/// Largest side of a bitmap or a blit, and what one program may hold: count, pixels, DIB section bytes.
const LIMIT: i32 = 4096;
const KEPT_BITMAPS: usize = 1024;
const BITMAP_PIXELS: usize = 24 * 1024 * 1024;
const DIB_BYTES: u64 = 128 << 20;
/// A pixel the source did not have (colors use 24 bits).
const MISSING: u32 = u32::MAX;

/// A bitmap of the program. While it is selected into a context its pixels live in that context's surface.
pub(super) struct Bitmap {
    pub(super) width: i32,
    pub(super) height: i32,
    pub(super) pixels: Vec<u32>,
    pub(super) dib: u64, // the program's own memory of a DIB section (0: the pixels are the kernel's)
    pub(super) top_down: bool,
    pub(super) depth: u8,     // 32, or 1 for a monochrome bitmap (stored as black and white)
    pub(super) selected: u32, // the memory context it is selected into, 0 for none
    doomed: bool,             // deleted while selected: it goes when it is taken out (as on Windows)
}

impl Bitmap {
    /// The memory of a DIB section (address, bytes) to keep for reuse: munmap gives nothing back here.
    fn dib_block(&self) -> Option<(u64, u64)> {
        (self.dib != 0).then_some((self.dib, self.width as u64 * self.height as u64 * 4))
    }
}

pub(super) fn index(handle: u64) -> Option<usize> {
    usize::try_from(handle.checked_sub(BITMAP_BASE)?).ok()
}

/// Where a blit takes its pixels from.
enum Source {
    Surface(u32),
    Dib { bits: u64, width: i32, height: i32, top_down: bool },
}

pub(super) fn call(p: &mut Process, rsp: u64, name: &str, a: [u64; 4]) -> Done {
    let none = Done::Return(0);
    match name {
        "CreateCompatibleDC" => match native::create_memory(p.id as u32, 1, 1) {
            0 => none,
            id => Done::Return(DC_BASE + id as u64),
        },
        "DeleteDC" => {
            let Some(id) = context_of(p, a[0]).filter(|&id| native::with(id, |w| w.hidden) == Some(true)) else {
                return none;
            };
            select(p, id, STOCK_BITMAP);
            native::close(id);
            Done::Return(1)
        }
        "CreateCompatibleBitmap" => Done::Return(new_bitmap(p, a[1] as i32, a[2] as i32)),
        "CreateDIBSection" => dib_section(p, a),
        "SelectObject" if a[1] == STOCK_BITMAP || index(a[1]).is_some_and(|i| i < KEPT_BITMAPS) => {
            let Some(id) = context_of(p, a[0]).filter(|&id| native::with(id, |w| w.hidden) == Some(true)) else {
                return none;
            };
            Done::Return(select(p, id, a[1]))
        }
        "DeleteObject" if index(a[0]).is_some_and(|i| i < KEPT_BITMAPS) => {
            let refund = match index(a[0]).and_then(|i| p.winx.bitmaps.get_mut(i)) {
                Some(Some(b)) if b.selected != 0 => {
                    // Windows says yes and deletes the bitmap when it is taken out of the context
                    b.doomed = true;
                    return Done::Return(1);
                }
                Some(slot @ Some(_)) => slot.take().map_or((0, None), |b| (b.pixels.len(), b.dib_block())),
                _ => return none,
            };
            p.winx.bitmap_pixels -= refund.0;
            p.winx.dib_free.extend(refund.1);
            Done::Return(1)
        }
        // BitBlt(dest, x, y, w, h, source, source x, source y, operation)
        "BitBlt" => {
            let [h, src, sx, sy, rop] = core::array::from_fn(|n| p.stack_argument(rsp, n as u64));
            blit(p, [a[0], a[1], a[2], a[3], h], Some((src, sx as i32, sy as i32, a[3] as i32, h as i32)), rop)
        }
        // StretchBlt(dest, x, y, w, h, source, source x, source y, source w, source h, operation)
        "StretchBlt" => {
            let [h, src, sx, sy, sw, sh, rop] = core::array::from_fn(|n| p.stack_argument(rsp, n as u64));
            blit(p, [a[0], a[1], a[2], a[3], h], Some((src, sx as i32, sy as i32, sw as i32, sh as i32)), rop)
        }
        // PatBlt(dest, x, y, w, h, operation): the brush of the context
        "PatBlt" => {
            let [h, rop] = core::array::from_fn(|n| p.stack_argument(rsp, n as u64));
            blit(p, [a[0], a[1], a[2], a[3], h], None, rop)
        }
        "GetPixel" => {
            let Some(id) = context_of(p, a[0]) else { return Done::Return(0xFFFF_FFFF) };
            let (x, y) = (a[1] as i32, a[2] as i32);
            let color = draw(p, id, (x, y, x.saturating_add(1), y.saturating_add(1)), |w| {
                (x >= 0 && y >= 0 && x < w.width && y < w.height).then(|| w.pixels[(y * w.width + x) as usize])
            });
            Done::Return(
                color.flatten().map_or(0xFFFF_FFFF, |c| ((c & 0xFF) << 16 | (c & 0xFF00) | (c >> 16 & 0xFF)) as u64),
            )
        }
        // Ellipse(context, left, top, right, bottom)
        "Ellipse" => {
            let Some(id) = context_of(p, a[0]) else { return none };
            let (left, top, right) = (a[1] as i32, a[2] as i32, a[3] as i32);
            let bottom = p.stack_argument(rsp, 0) as i32;
            draw(p, id, (left, top, right, bottom), |w| w.ellipse(left, top, right, bottom));
            Done::Return(1)
        }
        _ => Done::Next,
    }
}

/// A bitmap of the program's own, black; 0 when the size is not allowed or the program has too much.
pub(super) fn new_bitmap(p: &mut Process, width: i32, height: i32) -> u64 {
    if !(1..=LIMIT).contains(&width) || !(1..=LIMIT).contains(&height) {
        return 0;
    }
    let size = width as usize * height as usize;
    if p.winx.bitmap_pixels + size > BITMAP_PIXELS || crate::mem::spare() / 4 < size {
        return 0;
    }
    let mut pixels = Vec::new();
    if pixels.try_reserve_exact(size).is_err() {
        return 0;
    }
    pixels.resize(size, 0);
    p.winx.bitmap_pixels += size;
    add(p, Bitmap { width, height, pixels, dib: 0, top_down: true, depth: 32, selected: 0, doomed: false })
}

fn add(p: &mut Process, bitmap: Bitmap) -> u64 {
    let slot = match p.winx.bitmaps.iter().position(Option::is_none) {
        Some(slot) => slot,
        None if p.winx.bitmaps.len() < KEPT_BITMAPS => {
            p.winx.bitmaps.push(None);
            p.winx.bitmaps.len() - 1
        }
        None => {
            p.winx.bitmap_pixels -= bitmap.pixels.len();
            return 0;
        }
    };
    p.winx.bitmaps[slot] = Some(bitmap);
    BITMAP_BASE + slot as u64
}

/// `CreateDIBSection(context, &info, usage, &bits, section, offset)`: 32 bit, uncompressed. The pixels are memory of
/// the program that it writes itself (0x00RRGGBB, the first row on top when the height is negative).
fn dib_section(p: &mut Process, a: [u64; 4]) -> Done {
    let none = Done::Return(0);
    if !p.accessible(a[1], 40, false) || !p.accessible(a[3], 8, true) || p.peek32(a[1]) < 40 {
        return none;
    }
    let (width, height) = (p.peek32(a[1].wrapping_add(4)) as i32, p.peek32(a[1].wrapping_add(8)) as i32);
    let (depth, compression) = (p.peek32(a[1].wrapping_add(14)) & 0xFFFF, p.peek32(a[1].wrapping_add(16)));
    let (top_down, height) = (height < 0, height.unsigned_abs().min(i32::MAX as u32) as i32);
    if depth != 32 || compression != 0 || !(1..=LIMIT).contains(&width) || !(1..=LIMIT).contains(&height) {
        return none;
    }
    let bytes = width as u64 * height as u64 * 4;
    // pages are not given back before the program ends: a deleted section of the same size is used again (zeroed),
    // and the total of what was mapped is limited
    let bits = match p.winx.dib_free.iter().position(|&(_, size)| size == bytes) {
        Some(at) => {
            let (bits, _) = p.winx.dib_free.swap_remove(at);
            if !p.accessible(bits, bytes, true) {
                return none;
            }
            // SAFETY: the program's own mapping of `bytes` bytes, checked writable just now
            unsafe { core::ptr::write_bytes(bits as *mut u8, 0, bytes as usize) };
            bits as i64
        }
        None => {
            if p.winx.dib_bytes + bytes > DIB_BYTES {
                return none;
            }
            let bits = p.mmap(0, bytes, 3, 0x22, u64::MAX, 0);
            if bits < 0 {
                return none;
            }
            p.winx.dib_bytes += bytes;
            bits
        }
    };
    let (dib, pixels) = (bits as u64, Vec::new());
    let bitmap = Bitmap { width, height, pixels, dib, top_down, depth: 32, selected: 0, doomed: false };
    let handle = add(p, bitmap);
    if handle != 0 {
        p.store_qword(a[3], bits as u64);
    } else {
        p.winx.dib_free.push((bits as u64, bytes)); // no slot: the memory is kept for the next one
    }
    Done::Return(handle)
}

/// Selects a bitmap (or the stock one) into the memory context and answers the one that was in it.
fn select(p: &mut Process, id: u32, handle: u64) -> u64 {
    let new = (handle != STOCK_BITMAP).then(|| index(handle)).flatten();
    if let Some(slot) = new {
        match p.winx.bitmaps.get(slot) {
            Some(Some(b)) if b.selected == 0 => {}
            _ => return 0, // nothing there, or in another context already
        }
    }
    // drawing into a DIB section goes through a surface of its size (see `draw`)
    let mut shadow = Vec::new();
    if let Some(Some(b)) = new.and_then(|i| p.winx.bitmaps.get(i))
        && b.dib != 0
    {
        let size = b.width as usize * b.height as usize;
        let Some(pixels) = native::replacement(p.id as u32, 0, size, 0) else { return 0 };
        shadow = pixels;
    }
    let bitmaps = &mut p.winx.bitmaps;
    let mut freed = (0, None);
    let old = native::with(id, |w| {
        let old = w.bitmap;
        let pixels = core::mem::take(&mut w.pixels);
        if let Some(slot) = index(old).and_then(|i| bitmaps.get_mut(i)) {
            if let Some(b) = slot {
                b.selected = 0;
                if b.dib == 0 {
                    b.pixels = pixels;
                }
            }
            if slot.as_ref().is_some_and(|b| b.doomed) {
                freed = slot.take().map_or((0, None), |b| (b.pixels.len(), b.dib_block()));
            }
        }
        match new.and_then(|i| bitmaps.get_mut(i)).and_then(Option::as_mut) {
            Some(b) => {
                b.selected = id;
                (w.width, w.height) = (b.width, b.height);
                w.dib = (b.dib != 0).then_some((b.dib, b.top_down));
                w.pixels = if b.dib == 0 { core::mem::take(&mut b.pixels) } else { core::mem::take(&mut shadow) };
                w.bitmap = handle;
            }
            None => {
                (w.width, w.height, w.bitmap, w.dib) = (1, 1, 0, None);
                w.pixels = alloc::vec![0xFF_FFFF];
            }
        }
        old
    });
    p.winx.bitmap_pixels -= freed.0;
    p.winx.dib_free.extend(freed.1);
    match old {
        Some(0) => STOCK_BITMAP,
        Some(old) => old,
        None => 0,
    }
}

/// What a raster operation does to a pixel: whether it needs the source, and `(source, destination, brush)`.
fn operation(rop: u32) -> Option<(bool, fn(u32, u32, u32) -> u32)> {
    Some(match rop {
        0x00CC_0020 => (true, |s, _, _| s),
        0x0033_0008 => (true, |s, _, _| !s),
        0x0066_0046 => (true, |s, d, _| s ^ d),
        0x0088_00C6 => (true, |s, d, _| s & d),
        0x00EE_0086 => (true, |s, d, _| s | d),
        0x00BB_0226 => (true, |s, d, _| !s | d),
        0x0044_0328 => (true, |s, d, _| s & !d),
        0x0011_00A6 => (true, |s, d, _| !(s | d)),
        0x0055_0009 => (false, |_, d, _| !d),
        0x0000_0042 => (false, |_, _, _| 0),
        0x00FF_0062 => (false, |_, _, _| 0xFF_FFFF),
        0x00F0_0021 => (false, |_, _, b| b),
        0x005A_0049 => (false, |_, d, b| b ^ d),
        _ => return None,
    })
}

/// The pixels a blit copies, the part of the destination inside its surface: `dest` is (context, x, y, w, h),
/// `from` the source (context, x, y, w, h) when the operation has one.
fn blit(p: &mut Process, dest: [u64; 5], from: Option<(u64, i32, i32, i32, i32)>, rop: u64) -> Done {
    let none = Done::Return(0);
    let Some(id) = context_of(p, dest[0]) else { return none };
    let (x, y, w, h) = (dest[1] as i32, dest[2] as i32, dest[3] as i32, dest[4] as i32);
    let Some((needs_source, how)) = operation(rop as u32) else { return none };
    if !(1..=LIMIT).contains(&w) || !(1..=LIMIT).contains(&h) {
        return none;
    }
    let Some((width, height)) = native::with(id, |d| (d.width, d.height)) else { return none };
    // the rectangle of the destination that is inside the surface
    let (x0, y0) = ((x as i64).max(0), (y as i64).max(0));
    let (x1, y1) = ((x as i64 + w as i64).min(width as i64), (y as i64 + h as i64).min(height as i64));
    if x0 >= x1 || y0 >= y1 {
        return Done::Return(1);
    }
    let count = (x1 - x0) as usize * (y1 - y0) as usize;
    let mut taken = Vec::new();
    if needs_source {
        let Some((handle, sx, sy, sw, sh)) = from else { return none };
        if !(1..=LIMIT).contains(&sw) || !(1..=LIMIT).contains(&sh) || crate::mem::spare() / 4 < count {
            return none;
        }
        let Some(source) = source(p, handle) else { return none };
        if taken.try_reserve_exact(count).is_err() {
            return none;
        }
        let at = |px: i64, py: i64| {
            ((sx as i64 + (px - x as i64) * sw as i64 / w as i64), (sy as i64 + (py - y as i64) * sh as i64 / h as i64))
        };
        match source {
            Source::Surface(source) => {
                let read = native::with(source, |s| {
                    for py in y0..y1 {
                        for px in x0..x1 {
                            let (u, v) = at(px, py);
                            let inside = u >= 0 && v >= 0 && u < s.width as i64 && v < s.height as i64;
                            taken.push(if inside { s.pixels[(v * s.width as i64 + u) as usize] } else { MISSING });
                        }
                    }
                });
                if read.is_none() {
                    return none;
                }
            }
            Source::Dib { bits, width, height, top_down } => {
                for py in y0..y1 {
                    for px in x0..x1 {
                        let (u, v) = at(px, py);
                        taken.push(if u >= 0 && v >= 0 && u < width as i64 && v < height as i64 {
                            let row = if top_down { v } else { height as i64 - 1 - v };
                            // inside the memory checked in `source`
                            let pixel = unsafe {
                                ((bits + (row * width as i64 + u) as u64 * 4) as *const u32).read_unaligned()
                            };
                            pixel & 0xFF_FFFF
                        } else {
                            MISSING
                        });
                    }
                }
            }
        }
    }
    let area = (x0 as i32, y0 as i32, x1 as i32, y1 as i32);
    let done = draw(p, id, area, |d| {
        let brush = d.context.brush.unwrap_or(0);
        let mut next = taken.iter();
        for py in y0..y1 {
            for px in x0..x1 {
                let s = if needs_source { next.next().copied().unwrap_or(MISSING) } else { 0 };
                if s == MISSING && needs_source {
                    continue;
                }
                let at = (py * d.width as i64 + px) as usize;
                d.pixels[at] = how(s, d.pixels[at], brush) & 0xFF_FFFF;
            }
        }
    });
    Done::Return(done.is_some() as u64)
}

/// The surface of a source context, or the memory of the DIB section selected into it (checked for reading).
fn source(p: &mut Process, handle: u64) -> Option<Source> {
    let id = context_of(p, handle)?;
    let selected = native::with(id, |w| w.bitmap)?;
    match index(selected).and_then(|i| p.winx.bitmaps.get(i)) {
        Some(Some(b)) if b.dib != 0 => {
            let (bits, width, height, top_down) = (b.dib, b.width, b.height, b.top_down);
            p.accessible(bits, width as u64 * height as u64 * 4, false).then_some(Source::Dib {
                bits,
                width,
                height,
                top_down,
            })
        }
        _ => Some(Source::Surface(id)),
    }
}

/// Runs a drawing function on the context; `area` (left, top, right, bottom) is what it may read or change. For a
/// DIB section that part is fetched from the program's memory before and written back after, without the lock of
/// the window table held while the program's memory is touched.
pub(super) fn draw<R>(
    p: &mut Process,
    id: u32,
    area: (i32, i32, i32, i32),
    act: impl FnOnce(&mut native::Native) -> R,
) -> Option<R> {
    let (dib, width, height) = native::peek(id, |w| (w.dib, w.width, w.height))?;
    let Some((bits, top_down)) = dib else { return native::with(id, act) };
    let (left, top) = (area.0.clamp(0, width), area.1.clamp(0, height));
    let (right, bottom) = (area.2.clamp(left, width), area.3.clamp(top, height));
    if !p.accessible(bits, width as u64 * height as u64 * 4, true) {
        return None;
    }
    let (columns, rows) = ((right - left) as usize, (bottom - top) as usize);
    if columns == 0 || rows == 0 {
        return native::with(id, act);
    }
    let mut part: Vec<u32> = Vec::new();
    part.try_reserve_exact(columns * rows).ok()?;
    part.resize(columns * rows, 0);
    // where a row of the area lies in the program's memory
    let row_at = |y: i32| {
        let row = if top_down { y } else { height - 1 - y };
        bits + (row as u64 * width as u64 + left as u64) * 4
    };
    for (n, row) in part.chunks_mut(columns).enumerate() {
        let from = row_at(top + n as i32) as *const u8;
        // SAFETY: inside the program's mapping of the whole bitmap, checked above; bytes need no alignment
        unsafe { core::ptr::copy_nonoverlapping(from, row.as_mut_ptr() as *mut u8, columns * 4) };
    }
    let start = |n: usize| (top as usize + n) * width as usize + left as usize;
    let answer = native::with(id, |w| {
        if (w.dib, w.width, w.height) != (dib, width, height) {
            return None; // another thread selected something else meanwhile
        }
        for (n, row) in part.chunks(columns).enumerate() {
            w.pixels[start(n)..start(n) + columns].copy_from_slice(row);
        }
        let answer = act(w);
        for (n, row) in part.chunks_mut(columns).enumerate() {
            row.copy_from_slice(&w.pixels[start(n)..start(n) + columns]);
        }
        Some(answer)
    })??;
    for (n, row) in part.chunks(columns).enumerate() {
        let to = row_at(top + n as i32) as *mut u8;
        // SAFETY: as for reading
        unsafe { core::ptr::copy_nonoverlapping(row.as_ptr() as *const u8, to, columns * 4) };
    }
    Some(answer)
}
