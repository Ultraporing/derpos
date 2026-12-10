//! Mouse events, and the PS/2 mouse (the controller's second port, polled; no
//! IRQ12). It only reports while the desktop runs. The bytes arrive through
//! `keyboard::poll`.

use crate::cpu::{Deadline, inb, outb};
use crate::sync::Lock;
use crate::{cpu, input, keyboard};

/// Movement in screen coordinates (y grows downwards) and the buttons.
pub use crate::input::MouseEvent as Event;

struct Ps2Mouse {
    enabled: bool,
    packet: [u8; 4],
    size: usize, // 3 bytes per report, 4 with a wheel (IntelliMouse)
    length: usize,
    last_byte: u64, // ticks
}

static MOUSE: Lock<Ps2Mouse> = Lock::new(Ps2Mouse { enabled: false, packet: [0; 4], size: 3, length: 0, last_byte: 0 });

/// A byte from the mouse; a complete report goes to the input layer.
pub fn ps2_byte(byte: u8) {
    let Some(event) = packet(byte) else { return };
    input::submit(input::Event::Mouse(event));
}

fn packet(byte: u8) -> Option<Event> {
    let mut m = MOUSE.lock();
    if !m.enabled {
        return None;
    }
    // a packet that stalls for 100 ms lost a byte: start over
    let now = cpu::ticks();
    if now - m.last_byte > cpu::TIMER_HZ / 10 {
        m.length = 0;
    }
    m.last_byte = now;
    // bit 3 of the first byte is always set: resynchronizes after a loss
    if m.length == 0 && byte & 0x08 == 0 {
        return None;
    }
    let at = m.length;
    m.packet[at] = byte;
    m.length += 1;
    if m.length < m.size {
        return None;
    }
    m.length = 0;
    let [flags, x, y, z] = m.packet;
    if flags & 0xC0 != 0 {
        return None; // overflow
    }
    let dx = x as i32 - ((flags as i32) << 4 & 0x100);
    let dy = y as i32 - ((flags as i32) << 3 & 0x100);
    // the wheel: a signed nibble, positive when it turned towards the user (down)
    let wheel = if m.size == 4 { -(i32::from(z & 0x0F) - if z & 0x08 != 0 { 16 } else { 0 }) } else { 0 };
    Some(Event { dx, dy: -dy, buttons: flags & 7, absolute: None, wheel })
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

/// Changes the controller's configuration byte. The keyboard is held off so that the answer cannot be confused
/// with a scancode.
pub fn configure(change: impl FnOnce(u8) -> u8) -> bool {
    if inb(0x64) == 0xFF || !command(0xAD) {
        return false;
    }
    keyboard::poll();
    let mut done = false;
    if command(0x20) && wait_status(1, 1, 100) {
        let config = inb(0x60);
        done = command(0x60) && data(change(config));
    }
    command(0xAE);
    done
}

/// Opens the second port and turns on reporting. False without a PS/2 mouse.
pub fn enable() -> bool {
    crate::input::exclusive(enable_port)
}

fn enable_port() -> bool {
    {
        let mut m = MOUSE.lock();
        m.enabled = false;
        m.length = 0;
    }
    if inb(0x64) == 0xFF || !command(0xA8) {
        return false;
    }
    // second port clock on
    configure(|config| config & !0x20);
    let mut ok = send(0xF6); // defaults
    let wheel = ok && wheel_mode();
    ok = ok && send(0xF4); // enable reporting
    let mut m = MOUSE.lock();
    m.size = if wheel { 4 } else { 3 };
    m.enabled = ok;
    ok
}

/// The IntelliMouse handshake: sample rates 200, 100, 80 in a row turn the wheel on, the device ID answers 3.
/// A mouse without a wheel keeps ID 0 and its 3-byte reports.
fn wheel_mode() -> bool {
    let magic = [0xF3, 200, 0xF3, 100, 0xF3, 80, 0xF2];
    if !magic.iter().all(|&b| send(b)) {
        return false;
    }
    let end = Deadline::after_ms(100);
    while !end.expired() {
        if inb(0x64) & 0x21 == 0x21 {
            return inb(0x60) == 3;
        }
        core::hint::spin_loop();
    }
    false
}

pub fn disable() {
    let was_enabled = core::mem::replace(&mut MOUSE.lock().enabled, false);
    if was_enabled {
        crate::input::exclusive(|| send(0xF5));
    }
}
