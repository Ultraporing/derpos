//! `StretchDIBits` for 32 bit bitmaps: a program's own picture, scaled into its window. Everything the program
//! says (pointers, sizes, rectangles) is checked before a byte is read.

use super::*;

const LIMIT: i32 = 4096;

/// `StretchDIBits(context, x, y, w, h, source x, y, w, h, bits, &info, usage, operation)`.
pub(super) fn stretch(p: &mut Process, rsp: u64, a: [u64; 4]) -> Done {
    let none = Done::Return(0);
    let Some(id) = context_of(p, a[0]) else { return none };
    let mut arg = [0u64; 9];
    for (n, value) in arg.iter_mut().enumerate() {
        *value = p.stack_argument(rsp, n as u64);
    }
    let (to_x, to_y, to_w) = (a[1] as i32, a[2] as i32, a[3] as i32);
    let [to_h, from_x, from_y, from_w, from_h] = core::array::from_fn(|n| arg[n] as i32);
    let (bits, info) = (arg[5], arg[6]);
    // BITMAPINFOHEADER: size, width, height (negative: the first row is the top one), planes, bits, compression
    if !p.accessible(info, 40, false) {
        return none;
    }
    let (width, height) = (p.peek32(info.wrapping_add(4)) as i32, p.peek32(info.wrapping_add(8)) as i32);
    let (depth, compression) = (p.peek32(info.wrapping_add(14)) & 0xFFFF, p.peek32(info.wrapping_add(16)));
    let (top_down, height) = (height < 0, height.unsigned_abs().min(i32::MAX as u32) as i32);
    let sizes = [width, height, to_w, to_h, from_w, from_h];
    if depth != 32 || compression != 0 || sizes.iter().any(|&s| !(1..=LIMIT).contains(&s)) {
        return none;
    }
    if from_x < 0 || from_y < 0 || from_x > width - from_w || from_y > height - from_h {
        return none;
    }
    if !p.accessible(bits, width as u64 * height as u64 * 4, false) {
        return none;
    }
    let area = (to_x, to_y, to_x.saturating_add(to_w), to_y.saturating_add(to_h));
    let done = super::memdc::draw(p, id, area, |w| {
        let first_x = 0.max(to_x.saturating_neg());
        let last_x = to_w.min(w.width.saturating_sub(to_x));
        for y in 0.max(to_y.saturating_neg())..to_h.min(w.height.saturating_sub(to_y)) {
            // the source rectangle counts from the bottom row in a bottom-up bitmap
            let line = (y as i64 * from_h as i64 / to_h as i64) as i32;
            let row = if top_down { from_y + line } else { from_y + from_h - 1 - line };
            let start = bits + row as u64 * width as u64 * 4;
            let out = ((to_y + y) * w.width + to_x) as isize;
            for x in first_x..last_x {
                let column = from_x + (x as i64 * from_w as i64 / to_w as i64) as i32;
                // inside the range checked above
                let pixel = unsafe { ((start + column as u64 * 4) as *const u32).read_unaligned() };
                w.pixels[(out + x as isize) as usize] = pixel & 0xFF_FFFF;
            }
        }
    });
    Done::Return(if done.is_some() { from_h as u64 } else { 0 })
}
