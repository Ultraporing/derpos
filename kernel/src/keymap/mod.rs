//! Keyboard layouts: pure tables from a key (scancode set 1) and the modifiers to a character, with dead
//! keys and the list of layouts to switch between. The PS/2 path (`keyboard.rs`) calls `translate`; a USB or
//! other input layer can do the same (`usage_to_scancode` maps HID usages to the same codes).
//!
//! A layout has four levels (normal, shift, AltGr, AltGr+Shift) of 48 characters each, one for every key of the
//! main block in scancode order: 0x02..=0x0D, 0x10..=0x1B, 0x1E..=0x29, 0x2B..=0x35 and the extra key 0x56.
//! A space in a level means "no character"; a combining mark (U+0300 grave, U+0301 acute, U+0302 circumflex,
//! U+0303 tilde, U+0308 diaeresis) means a dead key. An empty level string means the layout has none.

mod compose;
mod latin;
mod nordic;
mod romance;
mod russian;
mod selftest;
mod state;
mod switch;
mod usage;

pub use compose::compose;
pub use selftest::selftest;
pub use state::*;
pub use switch::{Shortcut, Switcher};
pub use usage::usage_to_scancode;

pub const KEYS: usize = 48;

pub struct Layout {
    /// Name used by `kbd set`, like the xkb names: `us`, `de`, `fr`, `pt-br`.
    pub code: &'static str,
    pub name: &'static str,
    /// Two letters for the taskbar: EN, DE, FR.
    pub short: &'static str,
    pub normal: &'static str,
    pub shift: &'static str,
    pub altgr: &'static str,
    pub altgr_shift: &'static str,
}

/// All layouts; the index is the layout's number everywhere else.
pub fn layouts() -> &'static [Layout] {
    &ALL
}

static ALL: [Layout; 19] = [
    latin::US,
    latin::US_INTL,
    latin::UK,
    latin::DVORAK,
    latin::COLEMAK,
    latin::DE,
    latin::DE_NODEAD,
    latin::CH_DE,
    latin::NL,
    latin::PL,
    romance::FR,
    romance::ES,
    romance::IT,
    romance::PT_BR,
    nordic::SE,
    nordic::NO,
    nordic::DK,
    nordic::FI,
    russian::RU,
];

/// Caps Lock as the keyboard that last switched it has it (the Wayland server tells its clients).
static CAPS_LOCK: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

pub fn caps_lock() -> bool {
    CAPS_LOCK.load(core::sync::atomic::Ordering::Relaxed)
}

pub fn set_caps_lock(on: bool) {
    CAPS_LOCK.store(on, core::sync::atomic::Ordering::Relaxed);
}

/// The modifier state a key press is translated with.
#[derive(Clone, Copy, Default)]
pub struct Mods {
    pub shift: bool,
    pub altgr: bool,
    pub caps_lock: bool,
    pub num_lock: bool,
}

/// What a key press typed: one character, or two when a dead key could not be combined (the accent, then the key).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Typed {
    pub first: char,
    pub second: Option<char>,
}

fn single(c: char) -> Option<Typed> {
    Some(Typed { first: c, second: None })
}

/// Position of a key in the 48 character tables.
fn key_index(code: u8) -> Option<usize> {
    match code {
        0x02..=0x0D => Some(code as usize - 0x02),
        0x10..=0x1B => Some(12 + code as usize - 0x10),
        0x1E..=0x29 => Some(24 + code as usize - 0x1E),
        0x2B..=0x35 => Some(36 + code as usize - 0x2B),
        0x56 => Some(47),
        _ => None,
    }
}

fn at(level: &str, index: usize) -> Option<char> {
    level.chars().nth(index).filter(|&c| c != ' ')
}

pub fn is_dead(c: char) -> bool {
    ('\u{300}'..='\u{36F}').contains(&c)
}

/// The character of a key on one level, `None` if the key has none.
fn level_char(layout: &Layout, index: usize, mods: Mods) -> Option<char> {
    if mods.altgr {
        if mods.shift {
            if let Some(c) = at(layout.altgr_shift, index) {
                return Some(c);
            }
            // without its own level: the capital of the AltGr letter (ą -> Ą), never a multi character one
            let c = at(layout.altgr, index)?;
            let mut upper = c.to_uppercase();
            return match (upper.next(), upper.next()) {
                (Some(u), None) if c.is_alphabetic() => Some(u),
                _ => Some(c),
            };
        }
        return at(layout.altgr, index);
    }
    let (plain, shifted) = (at(layout.normal, index), at(layout.shift, index));
    // Caps Lock turns letters into capitals, not digits or punctuation
    let letter = plain.is_some_and(char::is_alphabetic) && shifted.is_some_and(char::is_alphabetic);
    if mods.shift != (mods.caps_lock && letter) { shifted } else { plain }
}

/// The keypad (not the separate cursor keys) with Num Lock on or off. Codes 0x37, 0x4A and 0x4E are always characters.
fn keypad(code: u8, num_lock: bool) -> Option<char> {
    match code {
        0x37 => Some('*'),
        0x4A => Some('-'),
        0x4E => Some('+'),
        0x47..=0x53 if num_lock => {
            Some(['7', '8', '9', '-', '4', '5', '6', '+', '1', '2', '3', '0', '.'][code as usize - 0x47])
        }
        0x47 => Some(crate::text::HOME),
        0x48 => Some(crate::text::UP),
        0x4B => Some(crate::text::LEFT),
        0x4D => Some(crate::text::RIGHT),
        0x4F => Some(crate::text::END),
        0x50 => Some(crate::text::DOWN),
        0x53 => Some(crate::text::DELETE),
        _ => None,
    }
}

/// Translates a key press (scancode set 1 make code of the main block, not the 0xE0 keys) to what it types.
/// `dead` holds a pending dead key between calls: it is set by a dead key and consumed by the next one.
pub fn translate(layout: &Layout, code: u8, mods: Mods, dead: &mut Option<char>) -> Option<Typed> {
    let c = match code {
        0x01 => '\x1b',
        0x0E => '\x08',
        0x0F => '\t',
        0x1C => '\n',
        0x39 => ' ',
        _ => match key_index(code) {
            Some(index) => level_char(layout, index, mods)?,
            None => keypad(code, mods.num_lock)?,
        },
    };
    if is_dead(c) {
        // the same dead key twice types the accent; another one types the first accent and stays pending
        return match dead.take() {
            None => {
                *dead = Some(c);
                None
            }
            Some(d) if d == c => single(compose::spacing(d)),
            Some(d) => {
                *dead = Some(c);
                single(compose::spacing(d))
            }
        };
    }
    match dead.take() {
        None => single(c),
        Some(d) => Some(match compose(d, c) {
            Some(joined) => Typed { first: joined, second: None },
            None if c == ' ' || compose::spacing(d) == c => Typed { first: compose::spacing(d), second: None },
            None => Typed { first: compose::spacing(d), second: Some(c) },
        }),
    }
}

/// The control character of Ctrl plus a key (Ctrl+C is 0x03), from the letter the layout puts on that key;
/// a layout without Latin letters (Russian) uses the US position.
pub fn control(layout: &Layout, code: u8) -> Option<char> {
    let index = key_index(code)?;
    let plain = at(layout.normal, index).filter(char::is_ascii_lowercase);
    let letter = plain.or_else(|| at(latin::US.normal, index).filter(char::is_ascii_lowercase))?;
    Some((letter as u8 & 0x1F) as char)
}
