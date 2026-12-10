//! Press and release events for programs that read them themselves: the records of the Linux event devices
//! (`struct input_event`, read from /dev/input/event0 and event1, see evdev.rs) and the console input records
//! of Windows (`INPUT_RECORD`, read with ReadConsoleInputW, see winapi/coninput.rs).
//!
//! The events come from the program's own input target (run.rs), so a program only ever sees what was typed
//! while it had the focus: nothing of other sessions or programs. Every queue is bounded; when one is full the
//! oldest record is dropped. A Linux program's queue fills only while it has the device open.

use super::*;
use crate::input::{self, Event, KeyEvent, Mods, MouseEvent, Source, Target, codes};
use alloc::collections::VecDeque;

/// Records one queue holds.
const LIMIT: usize = 512;
/// `struct input_event` on x86-64: timeval (two 64-bit words), type, code, value.
pub(super) const EVENT_SIZE: usize = 24;
/// `INPUT_RECORD`: the event type, two bytes of padding and the 16 bytes of the largest record.
pub(super) const RECORD_SIZE: usize = 20;
pub(super) const KEYBOARD: usize = 0;
pub(super) const MOUSE: usize = 1;

const EV_SYN: u16 = 0;
const EV_KEY: u16 = 1;
const EV_REL: u16 = 2;
const EV_ABS: u16 = 3;
pub(super) const BUTTONS: [(u8, u16); 3] =
    [(MouseEvent::LEFT, 0x110), (MouseEvent::RIGHT, 0x111), (MouseEvent::MIDDLE, 0x112)];

/// The text console's size in cells, for the positions in mouse records.
const COLUMNS: i32 = 80;
const ROWS: i32 = 25;

#[derive(Default)]
pub(super) struct Events {
    state: Lock<State>,
    /// Event device descriptors open, keyboard and mouse (copies made by dup and fork count).
    open: [AtomicU32; 2],
}

#[derive(Default)]
struct State {
    devices: [VecDeque<[u8; EVENT_SIZE]>; 2],
    console: VecDeque<[u8; RECORD_SIZE]>,
    /// A Windows program: key records are kept for it.
    windows: bool,
    /// ENABLE_MOUSE_INPUT: mouse records are kept too.
    console_mouse: bool,
    /// EVIOCGRAB on the keyboard: keys reach only the device, not the terminal.
    grab: bool,
    buttons: u8,
    /// The pointer in pixels of an 8 by 16 cell, for console mouse records.
    pointer: (i32, i32),
    target: Option<Target>,
    /// Keys held and the characters they typed, for the key up records.
    held: Vec<(u16, char)>,
}

/// Keys whose characters are remembered at the same time.
const HELD: usize = 16;

fn push<T>(queue: &mut VecDeque<T>, record: T) {
    if queue.len() >= LIMIT {
        queue.pop_front();
    }
    queue.push_back(record);
}

/// The time of an event as a timeval: seconds since 1970 and microseconds.
fn timeval() -> (u64, u64) {
    let ticks = cpu::ticks();
    (crate::clock::unix_time(), ticks % cpu::TIMER_HZ * (1_000_000 / cpu::TIMER_HZ))
}

fn input_event(time: (u64, u64), kind: u16, code: u16, value: i32) -> [u8; EVENT_SIZE] {
    let mut e = [0u8; EVENT_SIZE];
    e[0..8].copy_from_slice(&time.0.to_le_bytes());
    e[8..16].copy_from_slice(&time.1.to_le_bytes());
    e[16..18].copy_from_slice(&kind.to_le_bytes());
    e[18..20].copy_from_slice(&code.to_le_bytes());
    e[20..24].copy_from_slice(&value.to_le_bytes());
    e
}

/// dwControlKeyState of a console record.
fn control_state(mods: Mods, set1: u16) -> u32 {
    let mut state = 0;
    if mods.has(Mods::SHIFT) {
        state |= 0x10;
    }
    if mods.has(Mods::CTRL) {
        state |= 0x08;
    }
    if mods.has(Mods::ALT) {
        state |= 0x02;
    }
    if mods.has(Mods::ALTGR) {
        state |= 0x01 | 0x08; // Windows reports AltGr as right Alt with left Ctrl
    }
    if set1 & 0x100 != 0 {
        state |= 0x100; // ENHANCED_KEY
    }
    state
}

/// The UTF-16 character of a key record: none for cursor and function keys and for characters past the BMP.
fn record_char(c: char) -> u16 {
    match c {
        '\n' => 0x0D,
        '\x7f' => 0x08,
        '\u{E000}'..='\u{F8FF}' => 0,
        c if (c as u32) < 0x1_0000 => c as u16,
        _ => 0,
    }
}

fn key_record(down: bool, set1: u16, c: char, state: u32) -> [u8; RECORD_SIZE] {
    let mut r = [0u8; RECORD_SIZE];
    r[0] = 1; // KEY_EVENT
    r[4] = down as u8;
    r[8] = 1; // wRepeatCount
    r[10] = codes::virtual_key(set1);
    r[12] = set1 as u8; // wVirtualScanCode
    r[14..16].copy_from_slice(&record_char(c).to_le_bytes());
    r[16..20].copy_from_slice(&state.to_le_bytes());
    r
}

impl State {
    fn key(&mut self, linux: bool, key: &KeyEvent) {
        let set1 = codes::set1(key);
        let time = timeval();
        // a serial terminal sends characters: each becomes a press and a release
        let serial = key.source == Source::Serial;
        if linux && set1 != 0 {
            let (code, queue) = (codes::linux(set1), &mut self.devices[KEYBOARD]);
            let value = if !key.pressed {
                0
            } else if key.repeat {
                2
            } else {
                1
            };
            push(queue, input_event(time, EV_KEY, code, value));
            push(queue, input_event(time, EV_SYN, 0, 0));
            if serial {
                push(queue, input_event(time, EV_KEY, code, 0));
                push(queue, input_event(time, EV_SYN, 0, 0));
            }
        }
        if self.windows {
            let mods = if serial && codes::char_set1(key.key).1 { Mods::of(Mods::SHIFT) } else { key.mods };
            let state = control_state(mods, set1);
            // a release carries the character its press typed, as on Windows
            let held = self.held.iter().position(|&(code, _)| code == set1);
            let c = match (key.pressed, held) {
                _ if serial => key.key,
                (true, Some(at)) => {
                    self.held[at].1 = key.key;
                    key.key
                }
                (true, None) => {
                    if self.held.len() >= HELD {
                        self.held.remove(0);
                    }
                    self.held.push((set1, key.key));
                    key.key
                }
                (false, Some(at)) => self.held.swap_remove(at).1,
                (false, None) => key.key,
            };
            push(&mut self.console, key_record(key.pressed, set1, c, state));
            if serial {
                push(&mut self.console, key_record(false, set1, key.key, state));
            }
        }
    }

    fn mouse(&mut self, linux: bool, m: &MouseEvent) {
        let changed = self.buttons ^ m.buttons;
        self.buttons = m.buttons;
        if linux {
            let (time, queue) = (timeval(), &mut self.devices[MOUSE]);
            for (bit, button) in BUTTONS.into_iter().filter(|(bit, _)| changed & bit != 0) {
                push(queue, input_event(time, EV_KEY, button, (m.buttons & bit != 0) as i32));
            }
            if let Some((x, y)) = m.absolute {
                push(queue, input_event(time, EV_ABS, 0, x as i32));
                push(queue, input_event(time, EV_ABS, 1, y as i32));
            }
            for (code, value) in [(0u16, m.dx), (1, m.dy), (8, m.wheel)] {
                if value != 0 {
                    push(queue, input_event(time, EV_REL, code, value));
                }
            }
            push(queue, input_event(time, EV_SYN, 0, 0));
        }
        if !self.console_mouse {
            return;
        }
        let (x, y) = match m.absolute {
            Some((x, y)) => (x as i32 * COLUMNS * 8 / 0x1_0000, y as i32 * ROWS * 16 / 0x1_0000),
            None => (self.pointer.0.saturating_add(m.dx), self.pointer.1.saturating_add(m.dy)),
        };
        self.pointer = (x.clamp(0, COLUMNS * 8 - 1), y.clamp(0, ROWS * 16 - 1));
        let moved = m.dx != 0 || m.dy != 0 || m.absolute.is_some();
        // FROM_LEFT_1ST_BUTTON_PRESSED 1, RIGHTMOST_BUTTON_PRESSED 2, FROM_LEFT_2ND_BUTTON_PRESSED 4
        let buttons = m.buttons as u32 & 7;
        let mut record = |flags: u32, buttons: u32| {
            let mut r = [0u8; RECORD_SIZE];
            r[0] = 2; // MOUSE_EVENT
            r[4..6].copy_from_slice(&((self.pointer.0 / 8) as i16).to_le_bytes());
            r[6..8].copy_from_slice(&((self.pointer.1 / 16) as i16).to_le_bytes());
            r[8..12].copy_from_slice(&buttons.to_le_bytes());
            r[16..20].copy_from_slice(&flags.to_le_bytes());
            push(&mut self.console, r);
        };
        if moved || changed != 0 {
            record(moved as u32, buttons); // MOUSE_MOVED is 1
        }
        if m.wheel != 0 {
            record(4, buttons | (m.wheel.saturating_mul(120) as u32) << 16); // MOUSE_WHEELED, the delta in the high word
        }
    }
}

impl Events {
    /// The program reads the keys of `target` (None: it has no keyboard); `windows` keeps console records.
    pub(super) fn start(&self, target: Option<Target>, windows: bool) {
        let mut s = self.state.lock();
        s.target = target;
        s.windows = windows;
    }

    /// The program ended: the pointer goes back to whoever had it before.
    pub(super) fn end(&self) {
        let mut s = self.state.lock();
        if let Some(target) = s.target.take() {
            input::want_pointer(target, false);
        }
    }

    /// Takes one event of the program's target. False if the terminal must not see it (a grabbed keyboard).
    pub(super) fn push(&self, event: &Event) -> bool {
        let mut s = self.state.lock();
        match event {
            Event::Key(key) => {
                let linux = self.open[KEYBOARD].load(Ordering::Acquire) > 0;
                s.key(linux, key);
                !(linux && s.grab)
            }
            Event::Mouse(m) => {
                s.mouse(self.open[MOUSE].load(Ordering::Acquire) > 0, m);
                true
            }
        }
    }

    /// The pointer comes to the program while it reads it through a device or console records.
    fn route_pointer(&self, s: &State) {
        if let Some(target) = s.target {
            input::want_pointer(target, s.console_mouse || self.open[MOUSE].load(Ordering::Acquire) > 0);
        }
    }

    /// A descriptor of device `which` was made (open, dup, fork) or went away.
    pub(super) fn count(&self, which: usize, opened: bool) {
        let mut s = self.state.lock();
        if opened {
            self.open[which].fetch_add(1, Ordering::AcqRel);
        } else if self.open[which].fetch_sub(1, Ordering::AcqRel) == 1 {
            s.devices[which].clear();
            if which == KEYBOARD {
                s.grab = false; // the grab ends with the last descriptor
            }
        }
        self.route_pointer(&s);
    }

    pub(super) fn set_grab(&self, grab: bool) {
        self.state.lock().grab = grab;
    }

    /// Up to `max` whole records of device `which`, as bytes.
    pub(super) fn take(&self, which: usize, max: usize) -> Vec<u8> {
        let mut s = self.state.lock();
        let n = s.devices[which].len().min(max);
        s.devices[which].drain(..n).flatten().collect()
    }

    pub(super) fn waiting(&self, which: usize) -> bool {
        !self.state.lock().devices[which].is_empty()
    }

    /// ENABLE_MOUSE_INPUT of SetConsoleMode.
    pub(super) fn console_mouse(&self, on: bool) {
        let mut s = self.state.lock();
        s.console_mouse = on;
        self.route_pointer(&s);
    }

    /// Up to `max` console records, removed from the queue unless `peek`.
    pub(super) fn records(&self, max: usize, peek: bool) -> Vec<[u8; RECORD_SIZE]> {
        let mut s = self.state.lock();
        let n = s.console.len().min(max);
        if peek { s.console.iter().take(n).copied().collect() } else { s.console.drain(..n).collect() }
    }

    pub(super) fn record_count(&self) -> usize {
        self.state.lock().console.len()
    }

    pub(super) fn flush_records(&self) {
        self.state.lock().console.clear();
    }
}
