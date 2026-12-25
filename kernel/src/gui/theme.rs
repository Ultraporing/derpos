//! Desktop themes (issue #29): the colours of the desktop, the windows' frames, the taskbar and the start menu, and
//! the theme's own art (`rat`). The setting is `Display.DesktopTheme`; a lookup is an atomic load and a reference
//! to a static palette, cheap enough for every frame.

use super::draw::{Canvas, Rect};
use core::sync::atomic::{AtomicU8, Ordering};

/// The names in the settings file, in the order of `PALETTES`.
pub const THEMES: [&str; 2] = ["classic", "rat"];

pub struct Palette {
    pub desktop: u32,
    pub desktop_text: u32,
    pub window: u32,
    pub window_edge: u32,
    pub title_active: u32,
    pub title_inactive: u32,
    pub title_text: u32,
    pub taskbar: u32,
    pub taskbar_edge: u32,
    /// Buttons of the taskbar and the window frames.
    pub face: u32,
    pub face_hover: u32,
    pub face_on: u32,
    /// The clock of the taskbar under the pointer.
    pub tint: u32,
    pub close: u32,
    pub menu: u32,
    pub menu_head: u32,
    pub menu_hover: u32,
    pub menu_foot: u32,
    /// The inside of the mouse pointer (its outline stays black).
    pub pointer: u32,
    /// The programs' own widgets: toolbars and headers, their push buttons, the explorer's places (under the
    /// pointer, and a system's row), the chosen and every second row of a list. Text on `title_active` is
    /// `title_text`; widgets use `face`, `face_hover` and `face_on`, dialogs `window`.
    pub panel: u32,
    pub button: u32,
    pub side: u32,
    pub side_hover: u32,
    pub side_system: u32,
    pub row_chosen: u32,
    pub row_alt: u32,
    /// A row of a list box under the pointer.
    pub row_hover: u32,
}

const CLASSIC: Palette = Palette {
    desktop: 0x2A5A7A,
    desktop_text: 0x9CC0D8,
    window: 0xC0C0C0,
    window_edge: 0x202020,
    title_active: 0x1C3F94,
    title_inactive: 0x707880,
    title_text: 0xFFFFFF,
    taskbar: 0xC0C0C0,
    taskbar_edge: 0xFFFFFF,
    face: 0xE0E0E0,
    face_hover: 0xF4F4F4,
    face_on: 0x90A8D0,
    tint: 0xD8E4F4,
    close: 0xE08080,
    menu: 0xE8E8E8,
    menu_head: 0x1C3F94,
    menu_hover: 0x6080B8,
    menu_foot: 0xD0D0D0,
    pointer: 0xFFFFFF,
    panel: 0xD8D8D8,
    button: 0xF0F0F0,
    side: 0xE6E9EE,
    side_hover: 0xCCDDF4,
    side_system: 0xDDE6F0,
    row_chosen: 0xB8D0F0,
    row_alt: 0xEEF2F8,
    row_hover: 0xE4ECF8,
};

/// Fur greys and browns, the pink of ears, nose and tail.
const RAT: Palette = Palette {
    desktop: 0x3B3430,
    desktop_text: 0xD8B8A8,
    window: 0xC8BCB0,
    window_edge: 0x2A2420,
    title_active: 0x6B4A3A,
    title_inactive: 0x8A7E74,
    title_text: 0xFFF4EC,
    taskbar: 0xA89A8E,
    taskbar_edge: 0xE6DCD2,
    face: 0xE6DCD2,
    face_hover: 0xF4ECE4,
    face_on: 0xE8A8B0,
    tint: 0xF0D8DC,
    close: 0xD88A96,
    menu: 0xEDE4DA,
    menu_head: 0x6B4A3A,
    menu_hover: 0xC8848E,
    menu_foot: 0xD8CCC0,
    pointer: 0xF8E0E4,
    panel: 0xD8CCC0,
    button: 0xEFE6DE,
    side: 0xE8DED4,
    side_hover: 0xF0D8DC,
    side_system: 0xE0D2C8,
    row_chosen: 0xF0C8CE,
    row_alt: 0xF6F0EA,
    row_hover: 0xF6E4E6,
};

const PALETTES: [&Palette; 2] = [&CLASSIC, &RAT];

static CURRENT: AtomicU8 = AtomicU8::new(0);

/// Follows the setting (an index into `THEMES`; out of range is the classic theme).
pub fn set(theme: u8) {
    CURRENT.store(if (theme as usize) < THEMES.len() { theme } else { 0 }, Ordering::Relaxed);
}

pub fn current() -> u8 {
    CURRENT.load(Ordering::Relaxed)
}

pub fn name() -> &'static str {
    THEMES[current() as usize % THEMES.len()]
}

pub fn palette() -> &'static Palette {
    PALETTES[current() as usize % PALETTES.len()]
}

pub fn is_rat() -> bool {
    current() == 1
}

static SHOWN: AtomicU8 = AtomicU8::new(u8::MAX);

/// The theme's name if it is not the one the desktop drew last time (for the trace of the tests).
pub fn changed() -> Option<&'static str> {
    (SHOWN.swap(current(), Ordering::Relaxed) != current()).then(name)
}

/// The index of a theme name (any case), for the settings file.
pub fn find(name: &str) -> Option<u8> {
    THEMES.iter().position(|t| t.eq_ignore_ascii_case(name.trim())).map(|i| i as u8)
}

/// The desktop behind the windows: one colour, or the theme's wallpaper.
pub fn paint_desktop(canvas: &mut Canvas, cache: &mut super::rat::Wallpaper) {
    let (width, height) = (canvas.width, canvas.height);
    if is_rat() {
        canvas.copy_all(cache.pixels(width, height));
    } else {
        canvas.fill(Rect::new(0, 0, width, height), palette().desktop);
    }
}

/// Checks: names and palettes match, an unknown name is refused, the wallpaper has the rat in it.
pub fn selftest() -> bool {
    let names = find("RAT") == Some(1) && find("classic") == Some(0) && find("mouse").is_none();
    let mut wall = super::rat::Wallpaper::new();
    let pixels = wall.pixels(640, 480).to_vec();
    let drawn = pixels.iter().filter(|&&p| p != pixels[0]).count();
    names && PALETTES.len() == THEMES.len() && pixels.len() == 640 * 480 && drawn > 1000
}
