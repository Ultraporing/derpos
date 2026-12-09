//! The timer chip, the interrupt controller and the keyboard controller as far as DOS programs use them: the PIT
//! counts from the host's clock (channel 0 gives IRQ 0 = INT 8 at the rate the program set, 18.2 Hz otherwise),
//! the PIC takes end-of-interrupt writes and a mask, port 60h/64h give scan codes. Interrupts are put into the
//! guest only if the program hooked the vector (the stubs of the BIOS would do nothing the host does not already).

use super::{BIOS, Dos, Host};
use crate::cpu;

const PIT_HZ: u128 = 1_193_182;
/// What the interrupt table holds for INT 8, INT 9 and INT 1Ch until a program changes it.
pub(super) const DEFAULT_8: u16 = 0x808;
pub(super) const DEFAULT_IRET: u16 = 0x800;

#[derive(Default)]
pub struct Timer {
    pub reload: u32,
    epoch: u64,
    delivered: u64,
    /// Access mode of channel 0 (1 low byte, 2 high byte, 3 both) and whether the high byte comes next.
    access: u8,
    high_next: bool,
    write_low: u8,
    latch: Option<u16>,
    read_high: bool,
    pub mask: u8,
    pub speaker: u8,
    pub data: u8,
    pub toggle: u8,
    /// The guest leaves after each IRET because more timer interrupts are waiting.
    pub watching: bool,
}

impl Timer {
    pub fn new() -> Timer {
        Timer { reload: 65536, epoch: cpu::rdtsc(), access: 3, ..Timer::default() }
    }

    /// PIT clock cycles since the program started.
    fn cycles(&self) -> u128 {
        (cpu::rdtsc().saturating_sub(self.epoch) as u128) * PIT_HZ / cpu::tsc_per_second().max(1) as u128
    }

    fn counter(&self) -> u16 {
        let reload = self.reload.max(1) as u128;
        (reload - self.cycles() % reload) as u16
    }

    /// Interrupts that are due and not yet delivered (a backlog of more than a few is dropped).
    fn due(&mut self) -> u64 {
        let total = (self.cycles() / self.reload.max(1) as u128) as u64;
        if total > self.delivered + 8 {
            self.delivered = total - 8;
        }
        total - self.delivered
    }
}

impl<H: Host> Dos<H> {
    fn vector(&mut self, vector: usize) -> (u16, u16) {
        self.guest(0, vector as u16 * 4, 4)
            .map_or((0, 0), |v| (u16::from_le_bytes([v[0], v[1]]), u16::from_le_bytes([v[2], v[3]])))
    }

    /// Did the program take the vector? In protected mode its own interrupt table is in charge: always.
    pub(super) fn hooked(&mut self, vector: usize, default: u16) -> bool {
        self.machine.protected() || self.vector(vector) != (default, BIOS)
    }

    /// Puts one pending interrupt into the guest, if it can take one now.
    pub(super) fn deliver_interrupts(&mut self) {
        let timer = self.hooked(8, DEFAULT_8) || self.hooked(0x1C, DEFAULT_IRET);
        if timer && self.timer.mask & 1 == 0 && self.timer.due() > 0 && self.machine.inject(8) {
            self.timer.delivered += 1;
            // more ticks are waiting (the host looks only 100 times a second): come back after the handler
            self.timer.watching = self.timer.due() > 0;
            self.machine.watch_iret(self.timer.watching);
            return;
        }
        if self.timer.watching && self.timer.due() == 0 {
            self.timer.watching = false;
            self.machine.watch_iret(false);
        }
        self.sb_deliver();
        let keyboard = self.hooked(9, DEFAULT_IRET);
        if keyboard && self.timer.mask & 2 == 0 && !self.keyboard_busy {
            if let Some(&code) = self.scans.front() {
                if self.machine.inject(9) {
                    self.timer.data = code;
                    self.scans.pop_front();
                    self.keyboard_busy = true;
                }
            }
        }
    }

    pub(super) fn next_tick(&mut self) {
        if self.timer.due() > 0 && self.machine.inject_forced(8) {
            self.timer.delivered += 1;
        } else {
            self.timer.watching = false;
            self.machine.watch_iret(false);
        }
    }

    /// Is the guest waiting for an interrupt that will come (the timer is running)?
    pub(super) fn waiting_for_interrupt(&mut self) -> bool {
        self.machine.interrupt_flag()
            && (self.hooked(8, DEFAULT_8)
                || self.hooked(0x1C, DEFAULT_IRET)
                || self.hooked(9, DEFAULT_IRET)
                || self.hooked(super::sb::IRQ_VECTOR, DEFAULT_IRET))
    }

    /// Is an interrupt due that a program asked for (a timer tick, a scan code)?
    pub(super) fn interrupt_due(&mut self) -> bool {
        let timer = self.hooked(8, DEFAULT_8) || self.hooked(0x1C, DEFAULT_IRET);
        (timer && self.timer.mask & 1 == 0 && self.timer.due() > 0)
            || (self.hooked(9, DEFAULT_IRET) && !self.scans.is_empty() && !self.keyboard_busy)
            || self.sb_irq_due()
    }

    pub(super) fn port_in(&mut self, port: u16) -> u32 {
        if let Some(value) = self.vga_in(port) {
            return value;
        }
        if let Some(value) = self.opl_in(port) {
            return value;
        }
        if let Some(value) = self.sb_in(port) {
            return value;
        }
        match port {
            0x40 => {
                let current = self.timer.counter();
                let value = *self.timer.latch.get_or_insert(current);
                let byte = if self.timer.read_high { value >> 8 } else { value } as u32 & 0xFF;
                if self.timer.read_high {
                    self.timer.latch = None;
                }
                self.timer.read_high = !self.timer.read_high;
                byte
            }
            0x60 => self.timer.data as u32,
            // output buffer full if a scan code waits; the input buffer is always ready
            0x64 => (!self.scans.is_empty()) as u32,
            0x61 => {
                self.timer.toggle ^= 0x10; // the refresh bit toggles with every look
                (self.timer.speaker & 0x0F | self.timer.toggle) as u32
            }
            0x21 => self.timer.mask as u32,
            _ => 0xFF,
        }
    }

    pub(super) fn port_out(&mut self, port: u16, value: u32, bytes: u8) {
        if self.vga_out(port, value, bytes) {
            return;
        }
        if self.opl_out(port, value as u8) || self.sb_out(port, value as u8) {
            return;
        }
        let value = value as u8;
        match port {
            0x20 => {
                // end of interrupt: the keyboard may deliver the next scan code
                self.keyboard_busy = false;
                self.sb_eoi();
            }
            0x21 => self.timer.mask = value,
            0x42 => self.speaker_divisor(value),
            0x43 => {
                let (channel, access) = (value >> 6, value >> 4 & 3);
                if channel == 2 && access != 0 {
                    self.audio.access = access;
                    self.audio.high_next = false;
                }
                if channel == 0 {
                    if access == 0 {
                        self.timer.latch = Some(self.timer.counter());
                        self.timer.read_high = false;
                    } else {
                        self.timer.access = access;
                        self.timer.high_next = false;
                    }
                }
            }
            0x40 => {
                let reload = match (self.timer.access, self.timer.high_next) {
                    (1, _) => Some(value as u32),
                    (2, _) => Some((value as u32) << 8),
                    (_, false) => {
                        self.timer.write_low = value;
                        self.timer.high_next = true;
                        None
                    }
                    (_, true) => {
                        self.timer.high_next = false;
                        Some(self.timer.write_low as u32 | (value as u32) << 8)
                    }
                };
                if let Some(reload) = reload {
                    self.timer.reload = if reload == 0 { 65536 } else { reload };
                    self.timer.epoch = cpu::rdtsc();
                    self.timer.delivered = 0;
                }
            }
            0x61 => {
                self.timer.speaker = value;
                self.speaker_changed();
            }
            _ => {}
        }
    }
}
