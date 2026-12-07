//! The events every input driver produces: one key press or release, one mouse report.

/// Modifier keys held while an event happened (a set of flags).
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub struct Mods(u8);

impl Mods {
    pub const NONE: Mods = Mods(0);
    pub const SHIFT: u8 = 1;
    pub const CTRL: u8 = 2;
    pub const ALT: u8 = 4;
    pub const ALTGR: u8 = 8;

    /// A set made of the given flags.
    pub const fn of(flags: u8) -> Mods {
        Mods(flags)
    }

    /// Are all of `flags` held?
    pub fn has(self, flags: u8) -> bool {
        self.0 & flags == flags
    }

    /// The same set with `flag` added or removed.
    pub fn with(self, flag: u8, on: bool) -> Mods {
        Mods(if on { self.0 | flag } else { self.0 & !flag })
    }
}

/// Where an event came from; `KeyEvent::code` means something different for each.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// PS/2 scancode set 1: the make code, plus 0x100 for the extended (0xE0) keys.
    Ps2,
    /// The HID usage of the key (usage page 7).
    Usb,
    /// A terminal on COM1: no codes, no releases.
    Serial,
}

/// A key went down (or came up).
#[derive(Clone, Copy)]
pub struct KeyEvent {
    pub source: Source,
    /// The physical key, independent of the keyboard layout (see `Source`).
    pub code: u16,
    /// What the key means with the layout and the modifiers: a character, a control code (Ctrl+C is
    /// 0x03, Esc is 0x1B) or one of the `text` constants for cursor and function keys; '\0' for none.
    pub key: char,
    pub pressed: bool,
    /// An auto repeat of a key that is still held.
    pub repeat: bool,
    pub mods: Mods,
}

impl KeyEvent {
    /// The character of a press that types something.
    pub fn typed(&self) -> Option<char> {
        (self.pressed && self.key != '\0').then_some(self.key)
    }

    /// Is this a press of the key at `ps2` (scancode set 1) or `usb` (HID usage) with all `mods` held?
    /// The physical key is compared, so that the chord is the same on every keyboard layout.
    pub fn chord(&self, mods: u8, ps2: u16, usb: u16) -> bool {
        self.pressed
            && self.mods.has(mods)
            && match self.source {
                Source::Ps2 => self.code == ps2,
                Source::Usb => self.code == usb,
                Source::Serial => false,
            }
    }
}

/// Movement of the pointer in screen coordinates (y grows downwards) and the buttons held.
#[derive(Clone, Copy)]
pub struct MouseEvent {
    pub dx: i32,
    pub dy: i32,
    /// `MouseEvent::LEFT`, `RIGHT` and `MIDDLE`.
    pub buttons: u8,
    /// Where a tablet says the pointer is, as parts of `0xFFFF` of the screen; `dx` and `dy` are 0 then.
    pub absolute: Option<(u16, u16)>,
    /// Wheel steps, positive away from the user.
    pub wheel: i32,
}

impl MouseEvent {
    pub const LEFT: u8 = 1;
    pub const RIGHT: u8 = 2;
    pub const MIDDLE: u8 = 4;

    pub fn left(&self) -> bool {
        self.buttons & Self::LEFT != 0
    }
}

#[derive(Clone, Copy)]
pub enum Event {
    Key(KeyEvent),
    Mouse(MouseEvent),
}
