//! The color themes: a class to one of the sixteen colors of the text console (`PALETTE`), so the same color can
//! travel to a desktop terminal as a palette index. `default` and `high contrast` are for a dark background; text
//! on a light background (the desktop editor) gets the darker twin of each color.

use super::Class;
use core::sync::atomic::{AtomicU8, Ordering};

/// The sixteen colors of the VGA text mode, in their usual order.
pub const PALETTE: [u32; 16] = [
    0x000000, 0x0000AA, 0x00AA00, 0x00AAAA, 0xAA0000, 0xAA00AA, 0xAA5500, 0xAAAAAA, 0x555555, 0x5555FF, 0x55FF55,
    0x55FFFF, 0xFF5555, 0xFF55FF, 0xFFFF55, 0xFFFFFF,
];

/// The themes `Display.ColorTheme` names.
pub const THEMES: [&str; 2] = ["default", "high-contrast"];

/// Bit 0: colors on; the bits above: the theme.
static MODE: AtomicU8 = AtomicU8::new(1);

/// From the settings (`Display.Colors`, `Display.ColorTheme`).
pub fn configure(on: bool, theme: u8) {
    MODE.store(on as u8 | (theme.min(THEMES.len() as u8 - 1) << 1), Ordering::Relaxed);
}

/// Colors on in the settings, and the shell variable `NO_COLOR` not set (as https://no-color.org asks).
pub fn enabled() -> bool {
    MODE.load(Ordering::Relaxed) & 1 != 0 && crate::vars::variable_get("NO_COLOR").is_none()
}

fn high_contrast() -> bool {
    MODE.load(Ordering::Relaxed) >> 1 == 1
}

/// The palette index of a class on a dark background.
fn index(class: Class) -> usize {
    let strong = high_contrast();
    match class {
        Class::Plain => {
            if strong {
                15
            } else {
                7
            }
        }
        Class::Comment => {
            if strong {
                11
            } else {
                3
            }
        }
        Class::Keyword | Class::Heading | Class::Section => 14,
        Class::Type | Class::Code | Class::Command | Class::Executable => 10,
        Class::Str => 13,
        Class::Number | Class::Constant | Class::Unknown | Class::Archive => 12,
        Class::Function | Class::Variable | Class::Link | Class::Symlink => 11,
        Class::Preproc | Class::Key | Class::Directory => 9,
        Class::Option => {
            if strong {
                14
            } else {
                6
            }
        }
        Class::Emphasis => 15,
        Class::Match => 12,
        Class::Image => 13,
    }
}

/// The color of a class on the text console and in terminal windows (dark background).
pub fn color(class: Class) -> u32 {
    PALETTE[index(class)]
}

/// The palette index of a color, if it is one of the sixteen.
pub fn palette_index(rgb: u32) -> Option<u8> {
    PALETTE.iter().position(|&p| p == rgb).map(|i| i as u8)
}

/// The color of a class on a light background: the darker twin of the bright colors, plain text black.
pub fn color_on_light(class: Class) -> u32 {
    match index(class) {
        7 | 15 => 0x000000,
        i @ 8..=14 => PALETTE[i - 8],
        i => PALETTE[i],
    }
}
