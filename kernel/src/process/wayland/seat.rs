//! `wl_seat`: what the desktop gives a window or popup (keys with their releases, the pointer, close and resize) as
//! Wayland events. The keyboard follows the window the desktop types into, or the popup that holds it; the pointer the
//! surface under it, and while a button is held the one it went down in.

use super::conn::{Conn, Object};
use super::popup::FAR;
use super::surface::Role;
use super::wire::{self, Args, Event, Fault};
use super::*;
use crate::gui::native::{self, WM_CLOSE, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_RAW_KEY, WM_SIZE};

const WM_RBUTTONDOWN: u32 = 0x0204;
const WM_RBUTTONUP: u32 = 0x0205;
const WM_MBUTTONDOWN: u32 = 0x0207;
const WM_MBUTTONUP: u32 = 0x0208;
const WM_MOUSEWHEEL: u32 = 0x020A;
pub const BTN_LEFT: u32 = 0x110;
pub const BTN_RIGHT: u32 = 0x111;
pub const BTN_MIDDLE: u32 = 0x112;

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

/// What the client wants the pointer to look like while it is in its surfaces.
#[derive(Clone, Copy)]
pub struct Cursor {
    /// None: no pointer at all.
    pub surface: Option<u32>,
    pub hotspot: (i32, i32),
}

pub fn now() -> u32 {
    (crate::cpu::ticks() * 1000 / crate::cpu::TIMER_HZ) as u32
}

impl Conn {
    pub fn keyboards(&self) -> Vec<u32> {
        self.ids(|o| matches!(o, Object::Keyboard))
    }

    pub fn pointers(&self) -> Vec<u32> {
        self.ids(|o| matches!(o, Object::Pointer))
    }

    pub fn surface_of(&self, window: Option<u32>) -> Option<u32> {
        let window = window?;
        self.ids(|o| matches!(o, Object::Surface(s) if s.window == Some(window))).first().copied()
    }

    /// The serial of a key or button the client is told of: what it may ask a popup grab with.
    fn used(&mut self, serial: u32) {
        self.inputs.rotate_right(1);
        self.inputs[0] = serial;
    }

    /// The surface is gone: it has no keyboard or pointer any more.
    pub fn forget_surface(&mut self, id: u32) {
        self.focus = self.focus.filter(|&f| f != id);
        self.pointed = self.pointed.filter(|&p| p != id);
        if self.pointed.is_none() {
            self.held = 0;
        }
    }

    pub(super) fn pointer_request(&mut self, id: u32, opcode: u16, args: &mut Args) -> Result<(), Fault> {
        match opcode {
            0 => {
                let (_serial, surface) = (args.uint()?, args.uint()?);
                let hotspot = (args.int()?.clamp(-FAR, FAR), args.int()?.clamp(-FAR, FAR));
                if surface != 0 {
                    if self.surface(surface).is_none() {
                        return Err(wire::fault(id, wire::INVALID_OBJECT, "not a surface"));
                    }
                    self.give_role(surface, Role::Cursor, id)?;
                }
                // only the client the pointer is in says what it looks like
                if self.pointed.is_some() {
                    self.cursor = Some(Cursor { surface: (surface != 0).then_some(surface), hotspot });
                    native::touch();
                }
            }
            1 => self.remove(id),
            _ => return Err(super::globals::unknown(id)),
        }
        Ok(())
    }

    /// The cursor surface's picture moved: its hot spot stays where it was.
    pub fn cursor_moved(&mut self, surface: u32, (dx, dy): (i32, i32)) {
        if let Some(cursor) = &mut self.cursor
            && cursor.surface == Some(surface)
        {
            let moved = |at: i32, by: i32| at.saturating_sub(by).clamp(-FAR, FAR);
            cursor.hotspot = (moved(cursor.hotspot.0, dx), moved(cursor.hotspot.1, dy));
        }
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

    /// Follows the desktop's focus: the window it types into, or the popup of that window that holds the keyboard.
    /// True if this client got the keyboard.
    pub fn focus_window(&mut self, window: Option<u32>) -> bool {
        let mut surface = self.surface_of(window);
        if let Some(popup) = self.grabbing() {
            if self.window_of(popup) == window {
                surface = Some(popup);
            } else {
                self.dismiss_grabs();
            }
        }
        if surface == self.focus {
            return false;
        }
        let old = core::mem::replace(&mut self.focus, surface);
        let had = old.is_some();
        if let Some(old) = old {
            for keyboard in self.keyboards() {
                let serial = self.next_serial();
                self.send(Event::new(keyboard, 2).uint(serial).uint(old));
            }
            if surface.is_none() {
                self.modifiers.held = [false; 7];
            }
        }
        if let Some(surface) = surface {
            for keyboard in self.keyboards() {
                self.enter(keyboard, surface);
            }
        }
        // the windows are told which of them is active
        for changed in [old, surface].into_iter().flatten() {
            self.configure(changed);
        }
        surface.is_some() && !had
    }

    /// The pointer left the client's surfaces, unless it is still in the tree of `root`. A held button keeps it,
    /// except while a popup holds it: then the pointer goes where it is.
    pub fn pointer_root(&mut self, root: Option<u32>) {
        if let Some(old) = self.pointed
            && root != Some(self.root_of(old).0)
            && (self.held == 0 || self.grabbing().is_some())
        {
            self.leave_pointer();
        }
    }

    pub fn leave_pointer(&mut self) {
        let Some(old) = self.pointed.take() else { return };
        self.cursor = None;
        for pointer in self.pointers() {
            let serial = self.next_serial();
            self.send(Event::new(pointer, 1).uint(serial).uint(old));
            self.frame(pointer);
        }
        native::touch();
    }

    /// `wl_pointer.frame`, which ends a group of events from version 5 on.
    pub fn frame(&mut self, pointer: u32) {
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
        let (low, high) = (i32::from(lparam as u16 as i16), i32::from((lparam >> 16) as u16 as i16));
        // a place in the window is one in the surface from the geometry's corner on
        let origin = self.surface(surface).map_or((0, 0), |s| s.origin());
        let (x, y) = (low.saturating_add(origin.0), high.saturating_add(origin.1));
        match message {
            WM_MOUSEMOVE => self.motion(surface, x, y),
            WM_LBUTTONDOWN => self.button(surface, (x, y), BTN_LEFT, true),
            WM_LBUTTONUP => self.button(surface, (x, y), BTN_LEFT, false),
            WM_RBUTTONDOWN => self.button(surface, (x, y), BTN_RIGHT, true),
            WM_RBUTTONUP => self.button(surface, (x, y), BTN_RIGHT, false),
            WM_MBUTTONDOWN => self.button(surface, (x, y), BTN_MIDDLE, true),
            WM_MBUTTONUP => self.button(surface, (x, y), BTN_MIDDLE, false),
            WM_MOUSEWHEEL => self.wheel((wparam >> 16) as u16 as i16),
            WM_RAW_KEY => self.key(surface, wparam as u16, lparam != 0),
            WM_CLOSE => {
                if let Some(Role::Toplevel(toplevel)) = self.surface(surface).map(|s| s.role) {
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

    fn key(&mut self, window: u32, set1: u16, down: bool) {
        let changed = self.modifiers.key(set1, down);
        let code = crate::input::codes::linux(set1);
        let to_window = self.focus.is_some_and(|f| self.window_of(f) == self.window_of(window));
        if !to_window || code == 0 {
            return;
        }
        for keyboard in self.keyboards() {
            let serial = self.next_serial();
            self.used(serial);
            self.send(Event::new(keyboard, 3).uint(serial).uint(now()).uint(code.into()).uint(down.into()));
            if changed {
                self.send_modifiers(keyboard);
            }
        }
    }

    /// The topmost surface of the tree at a point of `root`'s, and the point in it.
    pub fn hit(&self, root: u32, x: i32, y: i32, depth: usize) -> Option<(u32, i32, i32)> {
        let Some(Object::Surface(surface)) = self.objects.get(&root) else { return None };
        for &part in surface.stack.iter().rev() {
            if part == root {
                if surface.takes(x, y) {
                    return Some((root, x, y));
                }
            } else if depth < super::subsurface::DEPTH
                && let Some(Object::Surface(child)) = self.objects.get(&part)
                && let Some(hit) =
                    self.hit(part, x.saturating_sub(child.position.0), y.saturating_sub(child.position.1), depth + 1)
            {
                return Some(hit);
            }
        }
        (surface.stack.is_empty() && surface.takes(x, y)).then_some((root, x, y))
    }

    /// Which surface of `root`'s tree gets the pointer at (x, y), and where in it.
    fn target(&self, root: u32, x: i32, y: i32) -> (u32, i32, i32) {
        if self.held != 0
            && self.grabbing().is_none()
            && let Some(pointed) = self.pointed
        {
            let (of, left, top) = self.root_of(pointed);
            if of == root {
                return (pointed, x.saturating_sub(left), y.saturating_sub(top));
            }
        }
        self.hit(root, x, y, 0).unwrap_or((root, x, y))
    }

    fn enter_pointer(&mut self, surface: u32, x: i32, y: i32) {
        if self.pointed == Some(surface) {
            return;
        }
        self.leave_pointer();
        self.pointed = Some(surface);
        for pointer in self.pointers() {
            let serial = self.next_serial();
            self.send(Event::new(pointer, 0).uint(serial).uint(surface).fixed(x).fixed(y));
            self.frame(pointer);
        }
    }

    pub fn motion(&mut self, root: u32, x: i32, y: i32) {
        let (surface, x, y) = self.target(root, x, y);
        self.enter_pointer(surface, x, y);
        for pointer in self.pointers() {
            self.send(Event::new(pointer, 2).uint(now()).fixed(x).fixed(y));
            self.frame(pointer);
        }
        if self.cursor.is_some() {
            native::touch();
        }
    }

    pub fn button(&mut self, root: u32, at: (i32, i32), button: u32, down: bool) {
        let (surface, x, y) = self.target(root, at.0, at.1);
        self.enter_pointer(surface, x, y);
        let bit = 1 << (button - BTN_LEFT).min(31);
        self.held = if down { self.held | bit } else { self.held & !bit };
        for pointer in self.pointers() {
            let serial = self.next_serial();
            self.used(serial);
            if down {
                self.press = Some((serial, surface));
            }
            self.send(Event::new(pointer, 3).uint(serial).uint(now()).uint(button).uint(down.into()));
            self.frame(pointer);
        }
    }

    /// `delta` in 120ths of a step, positive away from the user (up).
    pub fn wheel(&mut self, delta: i16) {
        if self.pointed.is_none() {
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
