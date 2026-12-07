//! `kbd`: keyboard layouts.

use crate::keymap::{self, Shortcut};
use crate::{println, script, settings};
use alloc::string::String;
use alloc::vec::Vec;

fn list() {
    let (current, enabled) = (keymap::current(), keymap::enabled_mask());
    for (i, layout) in keymap::layouts().iter().enumerate() {
        let mark = if i == current {
            '*'
        } else if enabled >> i & 1 != 0 {
            '+'
        } else {
            ' '
        };
        let missing = if keymap::drawable(layout) { "" } else { "  (font lacks glyphs: not usable)" };
        println!("{mark} {:<14} {}  {}{missing}", layout.code, layout.short, layout.name);
    }
    println!("* active, + enabled for switching; switch with {}", shortcut_text(keymap::shortcut()));
}

fn shortcut_text(shortcut: Shortcut) -> &'static str {
    match shortcut {
        Shortcut::None => "no shortcut (kbd next)",
        Shortcut::AltShift => "Alt+Shift",
        Shortcut::SuperSpace => "Super+Space",
        Shortcut::Both => "Alt+Shift or Super+Space",
    }
}

fn fail(message: &str) {
    println!("{message}");
    script::fail();
}

fn named(name: &str) -> Option<usize> {
    let index = keymap::find(name)?;
    keymap::drawable(&keymap::layouts()[index]).then_some(index)
}

/// `kbd`, `kbd list`, `kbd set <name>`, `kbd next`, `kbd enable|disable <name>`, `kbd shortcut <name>`.
pub fn kbd(args: &str) {
    let words = crate::pipe::words(args);
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    match words.as_slice() {
        [] => println!(
            "keyboard layout: {} ({}, {})",
            keymap::current_layout().code,
            keymap::current_code(),
            keymap::current_layout().name
        ),
        ["list"] => list(),
        ["set", name] => match named(name) {
            Some(i) => {
                settings::update(|s| s.layout = i);
                println!("keyboard layout: {} ({})", keymap::current_layout().code, keymap::current_code());
            }
            None => fail("kbd: no such layout, or its characters cannot be drawn (see: kbd list)"),
        },
        ["next"] => {
            keymap::next();
            println!("keyboard layout: {} ({})", keymap::current_layout().code, keymap::current_code());
        }
        ["enable", name] => match named(name) {
            Some(i) => settings::update(|s| s.layouts |= 1 << i),
            None => fail("kbd: no such layout (see: kbd list)"),
        },
        ["disable", name] => match keymap::find(name) {
            Some(i) if i != keymap::current() => settings::update(|s| s.layouts &= !(1 << i)),
            Some(_) => fail("kbd: the active layout stays enabled"),
            None => fail("kbd: no such layout (see: kbd list)"),
        },
        ["shortcut", name] => match Shortcut::parse(name) {
            Some(s) => settings::update(|settings| settings.shortcut = s),
            None => fail("usage: kbd shortcut altshift|supspace|both|none"),
        },
        _ => fail(
            "usage: kbd [list | set <name> | next | enable <name> | disable <name> | shortcut <altshift|supspace|both|none>]",
        ),
    }
}
