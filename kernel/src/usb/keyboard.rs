//! USB HID boot keyboard. The characters come from the layout system (`keymap`, the same tables and dead keys as
//! the PS/2 keyboard); keys held down repeat, and the lock keys switch their LEDs.
//! One transfer is kept queued on the interrupt endpoint.

use super::xhci::{self, Controller};
use crate::dma::Dma;
use crate::input::{self, KeyEvent, Mods, Source};
use crate::{cpu, keymap, println, text};
use alloc::collections::VecDeque;

/// Repeats that are late (the look came late, timer ticks were lost) are caught up to this many at once; the rest
/// are dropped rather than typed in a burst.
const CATCH_UP: u32 = 4;

pub struct Keyboard {
    pub controller: usize,
    device: usize,
    interface: u16,
    endpoint: u8,
    length: u32,
    errors: u8,
    report: Dma,
    last: [u8; 8],
    caps_lock: bool,
    num_lock: bool,
    /// A dead key (accent) waiting for its letter.
    dead: Option<char>,
    /// The key that repeats: usage, what it typed and the time stamp counter value of its next repeat. Timed by the
    /// TSC, not by ticks: the delay and rate (`input::repeat`) stay right even when ticks are late.
    held: Option<(u8, char, u64)>,
    pub reports: u64,
}

/// What a key of the keypad types (usages 0x54..=0x63).
fn keypad(usage: u8, num_lock: bool) -> char {
    const SIGNS: [char; 5] = ['/', '*', '-', '+', '\n'];
    const DIGITS: [char; 11] = ['1', '2', '3', '4', '5', '6', '7', '8', '9', '0', '.'];
    const MOVES: [char; 11] = [
        text::END,
        text::DOWN,
        text::PAGE_DOWN,
        text::LEFT,
        '\0',
        text::RIGHT,
        text::HOME,
        text::UP,
        text::PAGE_UP,
        text::INSERT,
        text::DELETE,
    ];
    match usage {
        0x54..=0x58 => SIGNS[usage as usize - 0x54],
        0x59..=0x63 if num_lock => DIGITS[usage as usize - 0x59],
        0x59..=0x63 => MOVES[usage as usize - 0x59],
        _ => '\0',
    }
}

/// Keys without a character in the layout tables.
fn special(usage: u8) -> char {
    match usage {
        0x3A..=0x45 => text::function(usage as usize - 0x3A + 1),
        0x49 => text::INSERT,
        0x4A => text::HOME,
        0x4B => text::PAGE_UP,
        0x4C => text::DELETE,
        0x4D => text::END,
        0x4E => text::PAGE_DOWN,
        0x4F => text::RIGHT,
        0x50 => text::LEFT,
        0x51 => text::DOWN,
        0x52 => text::UP,
        _ => '\0',
    }
}

impl Keyboard {
    pub fn is(&self, controller: usize, device: usize) -> bool {
        (self.controller, self.device) == (controller, device)
    }

    /// What a key press types: the character, and a character that comes before it (a dead key that could not
    /// combine). `modifiers` is the modifier byte of the report.
    fn key(&mut self, usage: u8, modifiers: u8) -> (char, Option<char>) {
        let (shift, ctrl) = (modifiers & 0x22 != 0, modifiers & 0x11 != 0);
        let alt = modifiers & 0x04 != 0;
        let altgr = modifiers & 0x40 != 0 || (ctrl && alt);
        match usage {
            0x39 => {
                self.caps_lock = !self.caps_lock;
                keymap::set_caps_lock(self.caps_lock);
                return ('\0', None);
            }
            0x53 => {
                self.num_lock = !self.num_lock;
                return ('\0', None);
            }
            0x54..=0x63 => return (keypad(usage, self.num_lock), None),
            _ => {}
        }
        let Some(code) = keymap::usage_to_scancode(usage) else { return (special(usage), None) };
        if ctrl && !alt && !altgr && modifiers & 0x40 == 0 {
            // Ctrl+letter is the control code, by the letter the layout puts on that key
            if let Some(c) = keymap::control(keymap::current_layout(), code) {
                return (c, None);
            }
        }
        let mods = keymap::Mods { shift, altgr, caps_lock: self.caps_lock, num_lock: self.num_lock };
        match keymap::translate(keymap::current_layout(), code, mods, &mut self.dead) {
            Some(typed) => match typed.second {
                Some(second) => (second, Some(typed.first)),
                None => (typed.first, None),
            },
            None => ('\0', None),
        }
    }

    /// Tells the keyboard which lock LEDs to light (best effort).
    fn leds(&self, c: &mut Controller) {
        let mut state = [self.num_lock as u8 | (self.caps_lock as u8) << 1];
        let _ = c.control(self.device, 0x21, 0x09, 0x0200, self.interface, &mut state);
    }

    /// The tick of the next repeat of a held key: the device sends nothing while a key stays down.
    pub fn next_repeat(&self) -> Option<u64> {
        let (_, _, due) = self.held?;
        let (now, second) = (cpu::rdtsc(), cpu::tsc_per_second().max(1));
        Some(cpu::ticks() + due.saturating_sub(now).saturating_mul(cpu::TIMER_HZ).div_ceil(second))
    }

    /// Types the repeats of the held key that are due.
    fn repeat(&mut self, typed: &mut VecDeque<KeyEvent>, event: impl Fn(u16, char, bool, bool, u8) -> KeyEvent) {
        let Some((usage, key, mut due)) = self.held else { return };
        let (now, period) = (cpu::rdtsc(), input::repeat::tsc_times().1.max(1));
        let mut caught = 0;
        while now >= due && caught < CATCH_UP && typed.len() < 64 {
            typed.push_back(event(usage as u16, key, true, true, self.last[0]));
            due += period;
            caught += 1;
        }
        if now >= due {
            due = now + period; // too late: the missed ones are not typed
        }
        self.held = Some((usage, key, due));
    }

    pub fn poll(&mut self, c: &mut Controller, typed: &mut VecDeque<KeyEvent>) {
        if self.errors >= 3 {
            return;
        }
        let mods = |m: u8| {
            Mods::of(0)
                .with(Mods::SHIFT, m & 0x22 != 0)
                .with(Mods::CTRL, m & 0x11 != 0)
                .with(Mods::ALT, m & 0x04 != 0)
                .with(Mods::ALTGR, m & 0x40 != 0)
        };
        let event = |code: u16, key: char, pressed: bool, repeat: bool, m: u8| KeyEvent {
            source: Source::Usb,
            code,
            key,
            pressed,
            repeat,
            mods: mods(m),
        };
        self.repeat(typed, event);
        match c.result(self.device, self.endpoint) {
            Ok(None) => return,
            Ok(Some(length)) => {
                self.errors = 0;
                let r: [u8; 8] = self.report.bytes()[..8].try_into().unwrap_or([0; 8]);
                // r[2] == 1: too many keys
                if length >= 8 && r[2] != 1 {
                    self.reports += 1;
                    let locks = (self.caps_lock, self.num_lock);
                    for &usage in &r[2..] {
                        if usage >= 4 && !self.last[2..].contains(&usage) && typed.len() < 60 {
                            let (key, before) = self.key(usage, r[0]);
                            if let Some(first) = before {
                                // the accent that did not combine: typed by no physical key
                                typed.push_back(event(0, first, true, true, r[0]));
                            }
                            typed.push_back(event(usage as u16, key, true, false, r[0]));
                            let delay = input::repeat::tsc_times().0;
                            self.held = (key != '\0').then(|| (usage, key, cpu::rdtsc() + delay));
                        }
                    }
                    for &usage in &self.last[2..] {
                        if usage >= 4 && !r[2..].contains(&usage) && typed.len() < 64 {
                            typed.push_back(event(usage as u16, '\0', false, false, r[0]));
                            if self.held.is_some_and(|h| h.0 == usage) {
                                self.held = None;
                            }
                        }
                    }
                    if self.held.is_some_and(|h| !r[2..].contains(&h.0)) {
                        self.held = None;
                    }
                    self.last = r;
                    if locks != (self.caps_lock, self.num_lock) {
                        self.leds(c);
                    }
                }
            }
            Err(_) => {
                self.errors += 1;
                if self.errors >= 3 {
                    println!("usb keyboard: too many errors, ignored from now on");
                    self.held = None; // a key held at that moment must not repeat for ever
                    return;
                }
            }
        }
        if c.submit(self.device, self.endpoint, self.report.phys(), self.length).is_err() {
            self.errors = 3;
            self.held = None;
        }
    }
}

/// Takes the device if it has a boot keyboard interface.
pub fn start(c: &mut Controller, controller: usize, device: usize) -> Option<Keyboard> {
    if c.devices[device].dead {
        return None;
    }
    let interface = xhci::interfaces(&c.devices[device].config).into_iter().find(|i| i.class == [3, 1, 1])?;
    let (endpoint, packet) = interface.endpoint(3, true)?;
    if c.configure(device, &interface).is_err() {
        println!("usb keyboard: configuration failed");
        return None;
    }
    let _ = c.control(device, 0x21, 0x0B, 0, interface.number as u16, &mut []); // boot protocol
    let _ = c.control(device, 0x21, 0x0A, 0, interface.number as u16, &mut []); // report on change
    let report = Dma::new(4096)?;
    let length = ((packet & 0x7FF) as u32).clamp(8, 64);
    c.submit(device, endpoint, report.phys(), length).ok()?;
    c.devices[device].drivers.push("keyboard");
    let keyboard = Keyboard {
        controller,
        device,
        interface: interface.number as u16,
        endpoint,
        length,
        errors: 0,
        report,
        last: [0; 8],
        caps_lock: false,
        num_lock: true,
        dead: None,
        held: None,
        reports: 0,
    };
    keyboard.leds(c);
    Some(keyboard)
}
