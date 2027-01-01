//! Pictures of surfaces: copies of committed buffers, and the composition of a surface with its subsurfaces. A copy
//! counts against the pixels of its program until it is dropped.

use super::shm::Buffer;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicUsize, Ordering};

/// Premultiplied ARGB.
pub struct Image {
    pub width: i32,
    pub height: i32,
    pub pixels: Vec<u32>,
    account: Arc<AtomicUsize>,
}

impl Drop for Image {
    fn drop(&mut self) {
        self.account.fetch_sub(self.pixels.len(), Ordering::AcqRel);
    }
}

impl Image {
    /// Clear pixels; `None` if the program has had its share or memory is short.
    pub fn clear(account: &Arc<AtomicUsize>, width: i32, height: i32) -> Option<Image> {
        if width <= 0 || height <= 0 {
            return None;
        }
        let size = (width as usize).checked_mul(height as usize)?;
        let take = |used: usize| used.checked_add(size).filter(|&n| n <= crate::limits::pixels());
        if crate::mem::spare() / 4 < size || account.try_update(Ordering::AcqRel, Ordering::Acquire, take).is_err() {
            return None;
        }
        let mut pixels = Vec::new();
        if pixels.try_reserve_exact(size).is_err() {
            account.fetch_sub(size, Ordering::AcqRel);
            return None;
        }
        pixels.resize(size, 0);
        Some(Image { width, height, pixels, account: account.clone() })
    }

    /// The picture of a buffer.
    pub fn copy(account: &Arc<AtomicUsize>, buffer: &Buffer) -> Option<Image> {
        let mut image = Image::clear(account, buffer.width, buffer.height)?;
        for (y, row) in image.pixels.chunks_mut(buffer.width as usize).enumerate() {
            buffer.row(0, y as i32, row);
            if buffer.opaque {
                row.iter_mut().for_each(|p| *p |= 0xFF00_0000);
            }
        }
        Some(image)
    }

    /// Draws `over` with its top left corner at (x, y), cut to this picture.
    pub fn blend(&mut self, over: &Image, x: i32, y: i32) {
        let (left, top) = (x.max(0), y.max(0));
        let right = x.saturating_add(over.width).min(self.width);
        let bottom = y.saturating_add(over.height).min(self.height);
        // wholly beside the picture
        if right <= left || bottom <= top {
            return;
        }
        for row in top..bottom {
            let from = ((row - y) * over.width + left - x) as usize;
            let to = (row * self.width + left) as usize;
            let count = (right - left) as usize;
            for (out, &source) in self.pixels[to..to + count].iter_mut().zip(&over.pixels[from..from + count]) {
                *out = over_pixel(source, *out);
            }
        }
    }
}

/// `source` over `below`, both premultiplied.
pub fn over_pixel(source: u32, below: u32) -> u32 {
    let alpha = source >> 24;
    match alpha {
        255 => source,
        0 if source == 0 => below,
        _ => {
            let rest = 255 - alpha;
            let mix = |shift: u32| {
                let below = (below >> shift & 0xFF) * rest / 255;
                ((source >> shift & 0xFF) + below).min(255) << shift
            };
            mix(0) | mix(8) | mix(16) | mix(24)
        }
    }
}
