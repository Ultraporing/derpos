//! The render thread: copies finished frames to video memory, so that drawing and input never wait for the slow
//! framebuffer. The scheduler puts it on whichever CPU is free. The desktop hands over a frame and goes on; if it
//! is faster than the screen, frames are replaced before they are shown.

use crate::sync::Mutex;
use crate::task;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

/// Video memory.
struct Screen {
    fb: *mut u32,
    width: usize,
    height: usize,
    stride: usize,
    bgr: bool,
    mode: crate::screen::Mode,
}

// the render thread is the only user of the pointer
unsafe impl Send for Screen {}

struct Shared {
    next: Mutex<Vec<u32>>, // the newest frame
    fresh: AtomicBool,
    stop: AtomicBool,
}

pub struct Presenter {
    shared: Arc<Shared>,
    thread: task::Handle,
}

impl Presenter {
    /// `fb` must point to `stride * height` pixels of video memory.
    pub unsafe fn new(
        fb: *mut u32,
        width: usize,
        height: usize,
        stride: usize,
        bgr: bool,
        mode: crate::screen::Mode,
    ) -> Presenter {
        let (w, h) = mode.picture(width, height);
        let shared = Arc::new(Shared {
            next: Mutex::new(alloc::vec![0; w * h]),
            fresh: AtomicBool::new(false),
            stop: AtomicBool::new(false),
        });
        let screen = Screen { fb, width, height, stride, bgr, mode };
        let theirs = shared.clone();
        let thread = task::spawn(move || run(screen, &theirs));
        Presenter { shared, thread }
    }

    pub fn show(&self, frame: &[u32]) {
        self.shared.next.lock().copy_from_slice(frame);
        self.shared.fresh.store(true, Ordering::Release);
        task::wake(self.key());
    }

    fn key(&self) -> usize {
        Arc::as_ptr(&self.shared) as usize
    }
}

impl Drop for Presenter {
    /// Returns when the last frame is on the screen and nothing else will be written to it.
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        task::wake(self.key());
        self.thread.join();
    }
}

fn run(screen: Screen, shared: &Shared) {
    let pixels = screen.width * screen.height;
    let plain = screen.mode == crate::screen::Mode::PLAIN;
    let (w, h) = screen.mode.picture(screen.width, screen.height);
    let mut work = alloc::vec![0; w * h];
    let mut front = alloc::vec![u32::MAX; pixels]; // no color: the first frame writes all
    // a turned or zoomed picture is first laid out as the screen wants it, then compared and copied like any other
    let mut turned = alloc::vec![0; if plain { 0 } else { pixels }];
    let key = shared as *const Shared as usize;
    loop {
        // read before the frame, so that a frame handed over just before the stop is still shown
        let stop = shared.stop.load(Ordering::Acquire);
        if shared.fresh.swap(false, Ordering::AcqRel) {
            core::mem::swap(&mut *shared.next.lock(), &mut work);
            let start = crate::cpu::rdtsc();
            let changed = if plain {
                screen.copy(&work, &mut front)
            } else {
                screen.lay_out(&work, &mut turned);
                screen.copy(&turned, &mut front)
            };
            let took = crate::cpu::rdtsc() - start;
            let (x0, y0, x1, y1, pixels) = changed;
            crate::display::flush(screen.fb, x0, y0, x1.saturating_sub(x0), y1.saturating_sub(y0), took, pixels);
        } else if stop {
            return;
        } else {
            task::wait(key, 1);
        }
    }
}

impl Screen {
    fn lay_out(&self, picture: &[u32], out: &mut [u32]) {
        let row = self.mode.picture(self.width, self.height).0;
        for (py, line) in out.chunks_exact_mut(self.width).enumerate() {
            for (px, pixel) in line.iter_mut().enumerate() {
                let (x, y) = self.mode.source(px, py, self.width, self.height);
                *pixel = picture[y * row + x];
            }
        }
    }

    /// Writes what differs from `front`, each changed stretch of a row in one go. Returns the rectangle around all
    /// of it (left, top, right, bottom; empty when nothing changed) and the pixels written.
    fn copy(&self, frame: &[u32], front: &mut [u32]) -> (usize, usize, usize, usize, usize) {
        let (mut left, mut top, mut right, mut bottom, mut pixels) = (usize::MAX, usize::MAX, 0, 0, 0);
        let rows = frame.chunks_exact(self.width).zip(front.chunks_exact_mut(self.width));
        for (y, (new, old)) in rows.enumerate().take(self.height) {
            if new == old {
                continue;
            }
            let mut x = 0;
            while let Some(skip) = new[x..].iter().zip(&old[x..]).position(|(a, b)| a != b) {
                let from = x + skip;
                let length = new[from..].iter().zip(&old[from..]).take_while(|(a, b)| a != b).count();
                self.write(y * self.stride + from, &new[from..from + length]);
                (left, right, pixels) = (left.min(from), right.max(from + length), pixels + length);
                x = from + length;
            }
            (top, bottom) = (top.min(y), y + 1);
            old.copy_from_slice(new);
        }
        (left.min(right), top.min(bottom), right, bottom, pixels)
    }

    fn write(&self, at: usize, pixels: &[u32]) {
        if self.bgr {
            // SAFETY: the stretch lies within one row of the screen; the string move is the fastest way into
            // write-combining memory
            unsafe {
                core::arch::asm!(
                    "rep movsd",
                    inout("rcx") pixels.len() => _,
                    inout("rsi") pixels.as_ptr() => _,
                    inout("rdi") self.fb.add(at) => _,
                    options(nostack, preserves_flags),
                );
            }
        } else {
            for (n, &c) in pixels.iter().enumerate() {
                let value = (c & 0xFF) << 16 | (c & 0xFF00) | (c >> 16 & 0xFF);
                // SAFETY: as above
                unsafe { self.fb.add(at + n).write_volatile(value) }
            }
        }
    }
}
