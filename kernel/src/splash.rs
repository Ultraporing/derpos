//! The boot screen: the rat's head and the name in the middle while the drivers start. It is drawn on the screen
//! only, not into the console's text, so repainting the console removes it; boot messages stay readable above it.
//! It stands while the drivers start, and at least `HOLD_US`: a fast machine would not show it at all.

use crate::{art, console, cpu, text};

const SCALE: usize = 4;
const GAP: usize = 16;
const HOLD_US: u64 = 1_500_000;

/// Draws the boot screen; the result goes to `done`.
pub fn show() -> u64 {
    console::overlay(|width, height, set| {
        let name = "DerpOS";
        let name_width = name.chars().map(|c| text::glyph(c).width() * SCALE).sum::<usize>();
        let (head_width, head_height) = art::HEAD.size();
        let tall = head_height + GAP + 16 * SCALE;
        if width < head_width.max(name_width) || height < tall {
            return;
        }
        let (left, top) = ((width - head_width) / 2, (height - tall) / 2);
        art::HEAD.draw(head_width, head_height, |x, y, colour, opacity| {
            set(left + x, top + y, art::blend(0, colour, opacity));
        });
        let mut x = (width - name_width) / 2;
        for c in name.chars() {
            let glyph = text::glyph(c);
            for dy in 0..16 * SCALE {
                for dx in 0..glyph.width() * SCALE {
                    if glyph.pixel(dx / SCALE, dy / SCALE) {
                        set(x + dx, top + head_height + GAP + dy, 0xE0E0E0);
                    }
                }
            }
            x += glyph.width() * SCALE;
        }
    });
    cpu::tsc_after_us(HOLD_US)
}

/// Waits out the rest of the boot screen's time and puts the boot messages back.
pub fn done(until: u64) {
    while cpu::rdtsc() < until {
        core::hint::spin_loop();
    }
    console::repaint();
}
