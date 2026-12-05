//! Mouse events, and the PS/2 mouse (the controller's second port, polled; no
//! IRQ12). It only reports while the desktop runs. The bytes arrive through
//! `keyboard::poll`.

use crate::cpu::{Deadline, inb, outb};
use crate::sync::Lock;
use crate::{cpu, keyboard};
use alloc::collections::VecDeque;

/// Movement in screen coordinates (y grows downwards) and the left button.
#[derive(Clone, Copy)]
pub struct Event {
    pub dx: i32,
    pub dy: i32,
    pub left: bool,
}

struct Ps2Mouse {
    enabled: bool,
    packet: [u8; 3],
    length: usize,
    last_byte: u64, // ticks
    events: VecDeque<Event>,
}

static MOUSE: Lock<Ps2Mouse> =
    Lock::new(Ps2Mouse { enabled: false, packet: [0; 3], length: 0, last_byte: 0, events: VecDeque::new() });

/// A byte from the mouse.
pub fn ps2_byte(byte: u8) {
    let mut m = MOUSE.lock();
    if !m.enabled {
        return;
    }
    // a packet that stalls for 100 ms lost a byte: start over
    let now = cpu::ticks();
    if now - m.last_byte > cpu::TIMER_HZ / 10 {
        m.length = 0;
    }
    m.last_byte = now;
    // bit 3 of the first byte is always set: resynchronizes after a loss
    if m.length == 0 && byte & 0x08 == 0 {
        return;
    }
    let at = m.length;
    m.packet[at] = byte;
    m.length += 1;
    if m.length < 3 {
        return;
    }
    m.length = 0;
    let [flags, x, y] = m.packet;
    if flags & 0xC0 != 0 || m.events.len() >= 256 {
        return; // overflow
    }
    let dx = x as i32 - ((flags as i32) << 4 & 0x100);
    let dy = y as i32 - ((flags as i32) << 3 & 0x100);
    m.events.push_back(Event { dx, dy: -dy, left: flags & 1 != 0 });
}

pub fn get() -> Option<Event> {
    MOUSE.lock().events.pop_front()
}

fn wait_status(mask: u8, want: u8, ms: u64) -> bool {
    let end = Deadline::after_ms(ms);
    while inb(0x64) & mask != want {
        if end.expired() {
            return false;
        }
        core::hint::spin_loop();
    }
    true
}

fn command(value: u8) -> bool {
    let ok = wait_status(2, 0, 100);
    if ok {
        outb(0x64, value);
    }
    ok
}

fn data(value: u8) -> bool {
    let ok = wait_status(2, 0, 100);
    if ok {
        outb(0x60, value);
    }
    ok
}

/// Sends one byte to the mouse and waits for its ACK. Keyboard bytes that
/// arrive meanwhile are kept.
fn send(value: u8) -> bool {
    if !command(0xD4) || !data(value) {
        return false;
    }
    let end = Deadline::after_ms(200);
    while !end.expired() {
        let status = inb(0x64);
        if status & 1 == 0 {
            core::hint::spin_loop();
            continue;
        }
        let byte = inb(0x60);
        if status & 0x20 == 0 {
            keyboard::byte(byte);
        } else if byte == 0xFA {
            return true;
        }
    }
    false
}

/// Opens the second port and turns on reporting. False without a PS/2 mouse.
pub fn enable() -> bool {
    {
        let mut m = MOUSE.lock();
        m.enabled = false;
        m.length = 0;
        m.events.clear();
    }
    if inb(0x64) == 0xFF || !command(0xA8) {
        return false;
    }
    // Configuration byte: second port clock on, its interrupt off. The keyboard
    // is held off so that the answer cannot be confused with a scancode.
    command(0xAD);
    keyboard::poll();
    if command(0x20) && wait_status(1, 1, 100) {
        let config = inb(0x60);
        if command(0x60) {
            data(config & !0x22);
        }
    }
    command(0xAE);
    let ok = send(0xF6) && send(0xF4); // defaults, enable reporting
    MOUSE.lock().enabled = ok;
    ok
}

pub fn disable() {
    let was_enabled = core::mem::replace(&mut MOUSE.lock().enabled, false);
    if was_enabled {
        send(0xF5);
        keyboard::poll();
    }
    MOUSE.lock().events.clear();
}
