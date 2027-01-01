//! `wl_seat`: what the desktop gives a window (keys with their releases, the pointer, close and resize) as Wayland
//! events. The keyboard follows the window the desktop types into, the pointer the window under it.

use super::conn::{Conn, Object};
use super::wire::Event;
use super::*;
use crate::gui::native::{self, WM_CLOSE, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_RAW_KEY, WM_SIZE};

const WM_RBUTTONDOWN: u32 = 0x0204;
const WM_RBUTTONUP: u32 = 0x0205;
const WM_MBUTTONDOWN: u32 = 0x0207;
const WM_MBUTTONUP: u32 = 0x0208;
const WM_MOUSEWHEEL: u32 = 0x020A;
const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;
const BTN_MIDDLE: u32 = 0x112;

/// The bits of `wl_keyboard.modifiers`, as the keymap has them.
const SHIFT: u32 = 1;
const CAPS: u32 = 2;
const CONTROL: u32 = 4;
const ALT: u32 = 8;
const ALTGR: u32 = 128;

/// The modifier keys held (by their set 1 codes). Caps Lock is the keyboard's own state.
#[derive(Default)]
pub struct Modifiers {
    held: [bool; 7],
}

impl Modifiers {
    const KEYS: [(u16, u32); 7] =
        [(0x2A, SHIFT), (0x36, SHIFT), (0x1D, CONTROL), (0x11D, CONTROL), (0x38, ALT), (0x138, ALTGR), (0x3A, 0)];

    /// True if the modifiers changed.
    fn key(&mut self, set1: u16, down: bool) -> bool {
        let Some(at) = Self::KEYS.iter().position(|k| k.0 == set1) else { return false };
        self.held[at] = down;
        true
    }

    fn depressed(&self) -> u32 {
        Self::KEYS.iter().zip(self.held).filter(|(_, held)| *held).fold(0, |mask, (k, _)| mask | k.1)
    }
}

pub fn now() -> u32 {
    (crate::cpu::ticks() * 1000 / crate::cpu::TIMER_HZ) as u32
}

impl Conn {
    fn keyboards(&self) -> Vec<u32> {
        self.ids(|o| matches!(o, Object::Keyboard))
    }

    fn pointers(&self) -> Vec<u32> {
        self.ids(|o| matches!(o, Object::Pointer))
    }

    fn surface_of(&self, window: Option<u32>) -> Option<u32> {
        let window = window?;
        self.ids(|o| matches!(o, Object::Surface(s) if s.window == Some(window))).first().copied()
    }

    /// The surface is gone: it has no keyboard or pointer any more.
    pub fn forget_surface(&mut self, id: u32) {
        self.focus = self.focus.filter(|&f| f != id);
        self.pointed = self.pointed.filter(|&p| p != id);
    }

    /// A new `wl_keyboard`: the keymap, the repeat rate, and the focus if the client has it.
    pub fn announce_keyboard(&mut self, keyboard: u32, version: u32) {
        self.send_keymap(keyboard);
        if version >= 4 {
            self.send(Event::new(keyboard, 5).int(25).int(500));
        }
        if let Some(surface) = self.focus {
            self.enter(keyboard, surface);
        }
    }

    pub fn send_keymaps(&mut self) {
        for keyboard in self.keyboards() {
            self.send_keymap(keyboard);
        }
    }

    fn send_keymap(&mut self, keyboard: u32) {
        let text = keymap::text();
        let Some(file) = keymap::file(&text, self.account.clone()) else { return };
        // XKB_V1, with its NUL
        let event = Event::new(keyboard, 0).uint(1).uint(text.len() as u32 + 1);
        // keyboards without end, none of whose keymaps are taken
        if !self.send_with(event, file, super::conn::WAITING) {
            self.dead = true;
        }
    }

    fn enter(&mut self, keyboard: u32, surface: u32) {
        let serial = self.next_serial();
        self.send(Event::new(keyboard, 1).uint(serial).uint(surface).array(&[]));
        self.send_modifiers(keyboard);
    }

    fn send_modifiers(&mut self, keyboard: u32) {
        let serial = self.next_serial();
        let (held, locked) = (self.modifiers.depressed(), if crate::keymap::caps_lock() { CAPS } else { 0 });
        self.send(Event::new(keyboard, 4).uint(serial).uint(held).uint(0).uint(locked).uint(0));
    }

    /// Follows the desktop's focus. True if this client got it.
    pub fn focus_window(&mut self, window: Option<u32>) -> bool {
        let surface = self.surface_of(window);
        if surface == self.focus {
            return false;
        }
        let old = core::mem::replace(&mut self.focus, surface);
        if let Some(old) = old {
            for keyboard in self.keyboards() {
                let serial = self.next_serial();
                self.send(Event::new(keyboard, 2).uint(serial).uint(old));
            }
            self.modifiers.held = [false; 7];
            self.configure(old);
        }
        let Some(surface) = surface else { return false };
        for keyboard in self.keyboards() {
            self.enter(keyboard, surface);
        }
        self.configure(surface);
        true
    }

    /// The pointer left the client's surface, unless it is still in the one of `window`.
    pub fn pointer_window(&mut self, window: Option<u32>) {
        if let Some(old) = self.pointed
            && self.surface_of(window) != Some(old)
        {
            self.pointed = None;
            for pointer in self.pointers() {
                let serial = self.next_serial();
                self.send(Event::new(pointer, 1).uint(serial).uint(old));
                self.frame(pointer);
            }
        }
    }

    /// `wl_pointer.frame`, which ends a group of events from version 5 on.
    fn frame(&mut self, pointer: u32) {
        if self.seat_version >= 5 {
            self.send(Event::new(pointer, 5));
        }
    }

    /// Takes what the desktop queued for the client's windows.
    pub fn input(&mut self) {
        for id in self.ids(|o| matches!(o, Object::Surface(s) if s.window.is_some())) {
            let Some(window) = self.surface(id).and_then(|s| s.window) else { continue };
            for event in native::take_events(window).unwrap_or_default() {
                self.window_event(id, event.message, event.wparam, event.lparam);
            }
        }
    }

    fn window_event(&mut self, surface: u32, message: u32, wparam: u64, lparam: u64) {
        let (low, high) = ((lparam & 0xFFFF) as i32, (lparam >> 16 & 0xFFFF) as i32);
        match message {
            WM_MOUSEMOVE => self.motion(surface, low, high),
            WM_LBUTTONDOWN => self.button(surface, (low, high), BTN_LEFT, true),
            WM_LBUTTONUP => self.button(surface, (low, high), BTN_LEFT, false),
            WM_RBUTTONDOWN => self.button(surface, (low, high), BTN_RIGHT, true),
            WM_RBUTTONUP => self.button(surface, (low, high), BTN_RIGHT, false),
            WM_MBUTTONDOWN => self.button(surface, (low, high), BTN_MIDDLE, true),
            WM_MBUTTONUP => self.button(surface, (low, high), BTN_MIDDLE, false),
            WM_MOUSEWHEEL => self.wheel(surface, (wparam >> 16) as u16 as i16),
            WM_RAW_KEY => self.key(surface, wparam as u16, lparam != 0),
            WM_CLOSE => {
                if let Some(toplevel) = self.surface(surface).and_then(|s| s.toplevel) {
                    self.send(Event::new(toplevel, 1));
                }
            }
            // not minimised
            WM_SIZE if wparam != 1 && lparam != 0 => {
                if let Some(s) = self.surface(surface) {
                    (s.wanted, s.maximised) = ((low, high), wparam == 2);
                    self.configure(surface);
                }
            }
            _ => {}
        }
    }

    fn key(&mut self, surface: u32, set1: u16, down: bool) {
        let changed = self.modifiers.key(set1, down);
        let code = crate::input::codes::linux(set1);
        if self.focus != Some(surface) || code == 0 {
            return;
        }
        for keyboard in self.keyboards() {
            let serial = self.next_serial();
            self.send(Event::new(keyboard, 3).uint(serial).uint(now()).uint(code.into()).uint(down.into()));
            if changed {
                self.send_modifiers(keyboard);
            }
        }
    }

    /// The position in the surface of a place in the window.
    fn local(&mut self, surface: u32, x: i32, y: i32) -> (i32, i32) {
        let origin = self.surface(surface).map_or((0, 0), |s| s.origin());
        (x.saturating_add(origin.0), y.saturating_add(origin.1))
    }

    fn enter_pointer(&mut self, surface: u32, x: i32, y: i32) {
        if self.pointed == Some(surface) {
            return;
        }
        self.pointed = Some(surface);
        for pointer in self.pointers() {
            let serial = self.next_serial();
            self.send(Event::new(pointer, 0).uint(serial).uint(surface).fixed(x).fixed(y));
            self.frame(pointer);
        }
    }

    fn motion(&mut self, surface: u32, x: i32, y: i32) {
        let (x, y) = self.local(surface, x, y);
        self.enter_pointer(surface, x, y);
        for pointer in self.pointers() {
            self.send(Event::new(pointer, 2).uint(now()).fixed(x).fixed(y));
            self.frame(pointer);
        }
    }

    fn button(&mut self, surface: u32, at: (i32, i32), button: u32, down: bool) {
        let (x, y) = self.local(surface, at.0, at.1);
        self.enter_pointer(surface, x, y);
        for pointer in self.pointers() {
            let serial = self.next_serial();
            self.send(Event::new(pointer, 3).uint(serial).uint(now()).uint(button).uint(down.into()));
            self.frame(pointer);
        }
    }

    /// `delta` in 120ths of a step, positive away from the user (up).
    fn wheel(&mut self, surface: u32, delta: i16) {
        if self.pointed != Some(surface) {
            return;
        }
        let steps = -i32::from(delta) / 120;
        for pointer in self.pointers() {
            if self.seat_version >= 5 {
                self.send(Event::new(pointer, 6).uint(0)); // the source is a wheel
                self.send(Event::new(pointer, 8).uint(0).int(steps));
            }
            self.send(Event::new(pointer, 4).uint(now()).uint(0).fixed(steps * 10));
            self.frame(pointer);
        }
    }
}
