//! How the picture lies on the screen: turned in quarter turns clockwise (monitors mounted upright or upside down)
//! and zoomed. Everything above draws an upright picture of its own size; the console and the desktop's presenter
//! turn and scale it on the way out. A change from the settings window is on trial: unless kept in time it goes back.

use crate::{console, cpu};
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

pub const TRIAL_SECONDS: u64 = 15;
pub const ZOOMS: [u16; 5] = [100, 125, 150, 175, 200];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Mode {
    pub turns: u8,
    /// Percent.
    pub zoom: u16,
}

impl Mode {
    pub const PLAIN: Mode = Mode { turns: 0, zoom: 100 };

    fn pack(self) -> u32 {
        u32::from(self.zoom) << 2 | u32::from(self.turns & 3)
    }

    fn unpack(value: u32) -> Mode {
        Mode { turns: (value & 3) as u8, zoom: (value >> 2) as u16 }
    }

    /// The size of the upright picture on a screen of `width` x `height`.
    pub fn picture(self, width: usize, height: usize) -> (usize, usize) {
        let (w, h) = if self.turns & 1 == 0 { (width, height) } else { (height, width) };
        (w * 100 / self.zoom as usize, h * 100 / self.zoom as usize)
    }

    /// The point of the picture shown at (px, py) of the screen.
    pub fn source(self, px: usize, py: usize, width: usize, height: usize) -> (usize, usize) {
        let (x, y) = match self.turns & 3 {
            0 => (px, py),
            1 => (py, width - 1 - px),
            2 => (width - 1 - px, height - 1 - py),
            _ => (height - 1 - py, px),
        };
        let (w, h) = self.picture(width, height);
        let zoom = self.zoom as usize;
        ((x * 100 / zoom).min(w - 1), (y * 100 / zoom).min(h - 1))
    }

    /// Calls `pixel` with every point of the screen that shows (x, y) of the picture.
    pub fn cover(self, x: usize, y: usize, width: usize, height: usize, mut pixel: impl FnMut(usize, usize)) {
        let zoom = self.zoom as usize;
        let span = |at: usize| (at * zoom).div_ceil(100)..((at + 1) * zoom).div_ceil(100);
        for v in span(y) {
            for u in span(x) {
                let (px, py) = match self.turns & 3 {
                    0 => (u, v),
                    1 => (width - 1 - v, u),
                    2 => (width - 1 - u, height - 1 - v),
                    _ => (v, height - 1 - u),
                };
                if px < width && py < height {
                    pixel(px, py);
                }
            }
        }
    }
}

static MODE: AtomicU32 = AtomicU32::new(100 << 2);
static GENERATION: AtomicU32 = AtomicU32::new(0);
/// The trial: the tick at which it ends (0: none) and the mode to go back to.
static DEADLINE: AtomicU64 = AtomicU64::new(0);
static BEFORE: AtomicU32 = AtomicU32::new(100 << 2);

pub fn mode() -> Mode {
    Mode::unpack(MODE.load(Ordering::Relaxed))
}

/// Counts the changes: whoever holds a canvas makes a new one when this moves.
pub fn generation() -> u32 {
    GENERATION.load(Ordering::Relaxed)
}

/// The zoom levels that leave enough room for the desktop on this screen.
pub fn zooms() -> impl Iterator<Item = u16> {
    let (width, height) = console::framebuffer().map_or((0, 0), |f| (f.1, f.2));
    let (long, short) = (width.max(height), width.min(height));
    ZOOMS.into_iter().filter(move |&z| z == 100 || (long * 100 / z as usize >= 640 && short * 100 / z as usize >= 480))
}

pub fn set(new: Mode) {
    let zoom = if zooms().any(|z| z == new.zoom) { new.zoom } else { 100 };
    let new = Mode { turns: new.turns & 3, zoom };
    DEADLINE.store(0, Ordering::Relaxed);
    if MODE.swap(new.pack(), Ordering::Relaxed) != new.pack() {
        console::lay_out(new);
        GENERATION.fetch_add(1, Ordering::Relaxed);
    }
}

/// The screen changed its size: the zoom is checked again and whoever holds a canvas makes a new one.
pub fn resized() {
    let now = mode();
    if !zooms().any(|z| z == now.zoom) {
        set(Mode { zoom: 100, ..now });
    }
    GENERATION.fetch_add(1, Ordering::Relaxed);
}
/// Changes the picture for a while.
pub fn try_out(new: Mode) {
    let before = if seconds_left().is_some() { Mode::unpack(BEFORE.load(Ordering::Relaxed)) } else { mode() };
    set(new);
    BEFORE.store(before.pack(), Ordering::Relaxed);
    DEADLINE.store(cpu::ticks() + TRIAL_SECONDS * cpu::TIMER_HZ, Ordering::Relaxed);
}

/// Of a running trial.
pub fn seconds_left() -> Option<u64> {
    let end = DEADLINE.load(Ordering::Relaxed);
    (end != 0).then(|| end.saturating_sub(cpu::ticks()).div_ceil(cpu::TIMER_HZ))
}

pub fn keep() {
    DEADLINE.store(0, Ordering::Relaxed);
}

pub fn revert() {
    if seconds_left().is_some() {
        set(Mode::unpack(BEFORE.load(Ordering::Relaxed)));
    }
}

/// Ends a trial whose time is up.
pub fn expire() {
    if seconds_left() == Some(0) {
        revert();
    }
}
