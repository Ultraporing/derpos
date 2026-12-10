//! Self test of the layout tables and the dead key and shortcut logic.

use super::*;
use alloc::vec::Vec;

fn layout(code: &str) -> &'static Layout {
    &layouts()[find(code).unwrap_or(0)]
}

/// The text a key press types (`None` for a dead key or nothing).
fn press(code: &str, key: u8, mods: Mods, dead: &mut Option<char>) -> Option<alloc::string::String> {
    let typed = translate(layout(code), key, mods, dead)?;
    Some(core::iter::once(typed.first).chain(typed.second).collect())
}

fn mods(shift: bool, altgr: bool, caps_lock: bool) -> Mods {
    Mods { shift, altgr, caps_lock, num_lock: true }
}

fn tables_ok() -> bool {
    let sound = layouts().iter().enumerate().all(|(i, l)| {
        [l.normal, l.shift, l.altgr, l.altgr_shift].iter().all(|s| s.is_empty() || s.chars().count() == KEYS)
            && !l.normal.is_empty()
            && !l.shift.is_empty()
            && layouts()[i + 1..].iter().all(|other| other.code != l.code)
            && l.short.len() == 2
            && find(l.code) == Some(i)
    });
    sound && layouts().len() <= 32
}

fn typing_ok() -> bool {
    let mut dead = None;
    let none = Mods { num_lock: true, ..Mods::default() };
    let mut text = |code, key, m| press(code, key, m, &mut dead);
    let basic = text("de", 0x15, none).as_deref() == Some("z")
        && text("de", 0x2C, none).as_deref() == Some("y")
        && text("us", 0x15, none).as_deref() == Some("y")
        && text("de", 0x1A, mods(true, false, false)).as_deref() == Some("Ü")
        && text("de", 0x10, mods(false, true, false)).as_deref() == Some("@")
        && text("de", 0x12, mods(false, true, false)).as_deref() == Some("€")
        && text("fr", 0x10, none).as_deref() == Some("a")
        && text("fr", 0x02, none).as_deref() == Some("&")
        && text("fr", 0x02, mods(true, false, false)).as_deref() == Some("1")
        && text("ru", 0x10, none).as_deref() == Some("й")
        && text("pl", 0x1E, mods(true, true, false)).as_deref() == Some("Ą")
        && text("dvorak", 0x10, none).as_deref() == Some("'")
        && text("de", 0x27, mods(false, false, true)).as_deref() == Some("Ö")
        && text("de", 0x02, mods(false, false, true)).as_deref() == Some("1")
        && text("de", 0x47, none).as_deref() == Some("7")
        && text("de", 0x47, Mods { num_lock: false, ..none }) == Some(alloc::string::String::from(crate::text::HOME));
    // dead keys: acute + e, acute + space, acute twice, circumflex + x (no such letter), then the pending state is gone
    let dead_ok = text("de", 0x0D, none).is_none()
        && text("de", 0x12, none).as_deref() == Some("é")
        && text("de", 0x0D, none).is_none()
        && text("de", 0x39, none).as_deref() == Some("´")
        && text("de", 0x0D, none).is_none()
        && text("de", 0x0D, none).as_deref() == Some("´")
        && text("de", 0x29, none).is_none()
        && text("de", 0x2D, none).as_deref() == Some("^x")
        && text("de", 0x2D, none).as_deref() == Some("x")
        && text("de-nodeadkeys", 0x0D, none).as_deref() == Some("´");
    basic && dead_ok
}

fn control_and_usage_ok() -> bool {
    control(layout("de"), 0x15) == Some('\x1A')
        && control(layout("ru"), 0x2E) == Some('\x03')
        && control(layout("us"), 0x2E) == Some('\x03')
        && usage_to_scancode(0x04) == Some(0x1E)
        && usage_to_scancode(0x1D) == Some(0x2C)
        && usage_to_scancode(0x27) == Some(0x0B)
        && usage_to_scancode(0xFF).is_none()
}

fn switching_ok() -> bool {
    let mut s = Switcher::new();
    let alt_shift = [(0x38, true), (0x2A, true), (0x2A, false), (0x38, false)];
    let fired = alt_shift.iter().map(|&(code, down)| s.feed(false, code, down, Shortcut::AltShift)).collect::<Vec<_>>();
    let mut s2 = Switcher::new();
    // Alt+Shift+A and the release must not switch
    let other = [(0x38, true), (0x2A, true), (0x1E, true), (0x1E, false), (0x2A, false), (0x38, false)];
    let quiet = other.iter().all(|&(code, down)| !s2.feed(false, code, down, Shortcut::AltShift));
    let mut s3 = Switcher::new();
    let sup = [s3.feed(true, 0x5B, true, Shortcut::SuperSpace), s3.feed(false, 0x39, true, Shortcut::SuperSpace)];
    let mut s4 = Switcher::new();
    let off = !s4.feed(true, 0x5B, true, Shortcut::None) && !s4.feed(false, 0x39, true, Shortcut::None);
    fired == [false, false, true, false] && quiet && sup == [false, true] && off
}

fn selection_ok() -> bool {
    let (before, mask) = (current(), enabled_mask());
    let (one, two) = (find("us").unwrap_or(0), find("de").unwrap_or(0));
    set_current(one);
    set_enabled_mask(1 << one | 1 << two);
    let first = next();
    let second = next();
    set_enabled_mask(mask);
    set_current(before);
    first == two && second == one
}

pub fn selftest() -> Vec<(&'static str, bool)> {
    alloc::vec![(
        "keymap layouts, key repeat values",
        tables_ok()
            && typing_ok()
            && control_and_usage_ok()
            && switching_ok()
            && selection_ok()
            && crate::input::repeat::selftest()
    )]
}
