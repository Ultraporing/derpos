//! The active layout, the layouts enabled for switching, and the switch shortcut. Plain atomics: the
//! keyboard path reads them without a lock.

use super::{Layout, Shortcut, layouts};
use crate::sync::Lock;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU8, AtomicU32, AtomicUsize, Ordering};

/// The default layout is the German one (the kernel's keyboard has always been German).
pub const DEFAULT: &str = "de";

static CURRENT: AtomicUsize = AtomicUsize::new(5);
static ENABLED: AtomicU32 = AtomicU32::new(1 << 5);
static SHORTCUT: AtomicU8 = AtomicU8::new(Shortcut::Both as u8);
/// Counts every change of layout or list, so a taskbar can tell cheaply that it must redraw.
static GENERATION: AtomicU32 = AtomicU32::new(0);

fn changed() {
    GENERATION.fetch_add(1, Ordering::Relaxed);
}

pub fn generation() -> u32 {
    GENERATION.load(Ordering::Relaxed)
}

/// Number of the layout with this `code` (`de`, `us`, ...; any case).
pub fn find(code: &str) -> Option<usize> {
    layouts().iter().position(|l| l.code.eq_ignore_ascii_case(code.trim()))
}

pub fn current() -> usize {
    CURRENT.load(Ordering::Relaxed).min(layouts().len() - 1)
}

pub fn current_layout() -> &'static Layout {
    &layouts()[current()]
}

/// Two letters of the active layout for the taskbar: EN, DE, FR ...
pub fn current_code() -> &'static str {
    current_layout().short
}

/// Can every character of the layout be drawn with the kernel's font?
pub fn drawable(layout: &Layout) -> bool {
    [layout.normal, layout.shift, layout.altgr, layout.altgr_shift]
        .iter()
        .flat_map(|level| level.chars())
        .all(|c| c == ' ' || super::is_dead(c) || crate::text::has_glyph(c))
}

/// Makes the layout active (it is also added to the enabled ones). False for a number that does not exist.
pub fn set_current(index: usize) -> bool {
    if index >= layouts().len() {
        return false;
    }
    CURRENT.store(index, Ordering::Relaxed);
    ENABLED.fetch_or(1 << index, Ordering::Relaxed);
    changed();
    true
}

/// The layouts to switch between, as a bit mask over the layout numbers.
pub fn enabled_mask() -> u32 {
    ENABLED.load(Ordering::Relaxed)
}

/// Sets the enabled layouts; the active one always stays in. Bits beyond the last layout are dropped.
pub fn set_enabled_mask(mask: u32) {
    let valid = (1u32 << layouts().len()) - 1;
    ENABLED.store((mask & valid) | 1 << current(), Ordering::Relaxed);
    changed();
}

/// The order the user chose for switching (layout numbers, 0xFF for an unused slot). Kept apart from the mask:
/// `order()` joins the two, so a layout enabled by `kbd enable` is simply appended.
static ORDER: Lock<[u8; 32]> = Lock::new([0xFF; 32]);

/// Only what the user ordered himself (empty: the order of the table).
pub fn chosen_order() -> Vec<usize> {
    ORDER.lock().iter().map(|&b| b as usize).filter(|&n| n < layouts().len()).collect()
}

/// The enabled layouts in switching order: the chosen order first, enabled layouts without a place after them in
/// the order of the table.
pub fn order() -> Vec<usize> {
    let mask = enabled_mask();
    let stored = *ORDER.lock();
    let mut list: Vec<usize> = Vec::new();
    for n in stored.iter().map(|&b| b as usize).chain(0..layouts().len()) {
        if n < layouts().len() && mask >> n & 1 != 0 && !list.contains(&n) {
            list.push(n);
        }
    }
    list
}

/// Sets the switching order (numbers that do not exist, or twice, are skipped). It does not change which layouts
/// are enabled.
pub fn set_order(list: &[usize]) {
    let mut stored = [0xFF; 32];
    let valid = list.iter().copied().filter(|&n| n < layouts().len().min(32));
    for (slot, n) in stored.iter_mut().zip(valid) {
        *slot = n as u8;
    }
    *ORDER.lock() = stored;
    changed();
}

/// Switches to the next enabled layout in the chosen order (wraps around); the number of the new one.
pub fn next() -> usize {
    let (list, from) = (order(), current());
    let at = list.iter().position(|&n| n == from);
    let to = match at {
        Some(i) => list.get((i + 1) % list.len()).copied(),
        None => list.first().copied(),
    }
    .unwrap_or(from);
    CURRENT.store(to, Ordering::Relaxed);
    changed();
    to
}

pub fn shortcut() -> Shortcut {
    Shortcut::from_u8(SHORTCUT.load(Ordering::Relaxed))
}

pub fn set_shortcut(shortcut: Shortcut) {
    SHORTCUT.store(shortcut as u8, Ordering::Relaxed);
    changed();
}
