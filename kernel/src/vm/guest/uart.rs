//! A 16550A serial port at 0x3F8 (interrupt 4): the guest's console. What it sends is handed to the caller, what the
//! user types waits in a bounded queue. Uses nothing of the kernel.

extern crate alloc;

use alloc::collections::VecDeque;

const ROOM: usize = 256;

#[derive(Default)]
pub struct Uart {
    interrupt_enable: u8,
    line_control: u8,
    modem_control: u8,
    fifo: bool,
    scratch: u8,
    divisor: [u8; 2],
    received: VecDeque<u8>,
    /// The "transmitter empty" interrupt waits to be seen.
    empty_pending: bool,
}

impl Uart {
    /// Can another typed byte be taken?
    pub fn room(&self) -> bool {
        self.received.len() + 8 <= ROOM
    }

    pub fn receive(&mut self, byte: u8) {
        if self.received.len() < ROOM {
            self.received.push_back(byte);
        }
    }

    fn loopback(&self) -> bool {
        self.modem_control & 0x10 != 0
    }

    /// The level of the interrupt line.
    pub fn interrupting(&self) -> bool {
        self.interrupt_enable & 1 != 0 && !self.received.is_empty()
            || self.interrupt_enable & 2 != 0 && self.empty_pending
    }

    /// A write to register `port & 7`; the byte the guest sends to the console, if it did.
    pub fn write(&mut self, port: u16, value: u8) -> Option<u8> {
        let divisor = self.line_control & 0x80 != 0;
        match port & 7 {
            0 if divisor => self.divisor[0] = value,
            1 if divisor => self.divisor[1] = value,
            0 => {
                self.empty_pending = true;
                if !self.loopback() {
                    return Some(value);
                }
                self.receive(value);
            }
            1 => {
                if value & 2 != 0 && self.interrupt_enable & 2 == 0 {
                    self.empty_pending = true;
                }
                self.interrupt_enable = value & 0x0F;
            }
            2 => {
                self.fifo = value & 1 != 0;
                if value & 2 != 0 {
                    self.received.clear();
                }
            }
            3 => self.line_control = value,
            4 => self.modem_control = value & 0x1F,
            7 => self.scratch = value,
            _ => {}
        }
        None
    }

    pub fn read(&mut self, port: u16) -> u8 {
        let divisor = self.line_control & 0x80 != 0;
        match port & 7 {
            0 if divisor => self.divisor[0],
            1 if divisor => self.divisor[1],
            0 => self.received.pop_front().unwrap_or(0),
            1 => self.interrupt_enable,
            2 => {
                let fifo = if self.fifo { 0xC0 } else { 0 };
                if self.interrupt_enable & 1 != 0 && !self.received.is_empty() {
                    fifo | 0x04
                } else if self.interrupt_enable & 2 != 0 && self.empty_pending {
                    self.empty_pending = false;
                    fifo | 0x02
                } else {
                    fifo | 0x01
                }
            }
            3 => self.line_control,
            4 => self.modem_control,
            // data ready, transmitter always empty
            5 => 0x60 | u8::from(!self.received.is_empty()),
            // in loopback the outputs come back as inputs; else: carrier, data set ready, clear to send
            6 if self.loopback() => {
                let m = self.modem_control;
                (m & 1) << 5 | (m & 2) << 3 | (m & 0x0C) << 4
            }
            6 => 0xB0,
            _ => self.scratch,
        }
    }
}
