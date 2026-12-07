//! The shortcut that switches to the next layout: Alt+Shift (on release, when nothing else was pressed
//! in between) or Super+Space.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Shortcut {
    None = 0,
    AltShift = 1,
    SuperSpace = 2,
    Both = 3,
}

impl Shortcut {
    pub fn from_u8(v: u8) -> Shortcut {
        match v {
            0 => Shortcut::None,
            1 => Shortcut::AltShift,
            2 => Shortcut::SuperSpace,
            _ => Shortcut::Both,
        }
    }

    pub fn name(self) -> &'static str {
        ["none", "altshift", "supspace", "both"][self as usize]
    }

    pub fn parse(text: &str) -> Option<Shortcut> {
        (0..4).map(|v| Shortcut::from_u8(v)).find(|s| s.name().eq_ignore_ascii_case(text.trim()))
    }

    fn alt_shift(self) -> bool {
        matches!(self, Shortcut::AltShift | Shortcut::Both)
    }

    fn super_space(self) -> bool {
        matches!(self, Shortcut::SuperSpace | Shortcut::Both)
    }
}

/// Follows the modifier keys of the keyboard to find the shortcut.
#[derive(Default)]
pub struct Switcher {
    alt: bool,
    shift: bool,
    super_key: bool,
    /// Alt and Shift went down together and no other key came in between.
    clean: bool,
}

impl Switcher {
    pub const fn new() -> Switcher {
        Switcher { alt: false, shift: false, super_key: false, clean: false }
    }

    /// Feed every key event (`code` without the release bit). True: switch to the next layout now, and the key
    /// belongs to the shortcut (do not type it).
    pub fn feed(&mut self, extended: bool, code: u8, down: bool, shortcut: Shortcut) -> bool {
        let both_before = self.alt && self.shift;
        match (extended, code) {
            (false, 0x38) => self.alt = down,
            (false, 0x2A | 0x36) => self.shift = down,
            (true, 0x5B | 0x5C) => self.super_key = down,
            (false, 0x39) if down && self.super_key && shortcut.super_space() => return true,
            _ if down => self.clean = false,
            _ => {}
        }
        if !both_before && self.alt && self.shift {
            self.clean = true;
        }
        let released = both_before && !(self.alt && self.shift);
        if released {
            let fire = self.clean && shortcut.alt_shift();
            self.clean = false;
            return fire;
        }
        false
    }
}
