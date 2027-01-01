//! The timer chip, the interrupt controller and the keyboard controller as far as DOS programs use them: the PIT
//! counts from the host's clock (channel 0 gives IRQ 0 = INT 8 at the rate the program set, 18.2 Hz otherwise),
//! the PIC takes end-of-interrupt writes and a mask, port 60h/64h give scan codes. Interrupts are put into the
//! guest only if the program hooked the vector (the stubs of the BIOS would do nothing the host does not already).

use super::packet::IRQ;
use super::{BIOS, Dos, Host};
use crate::cpu;

const PIT_HZ: u128 = 1_193_182;
/// What the interrupt table holds for INT 8, INT 9 and INT 1Ch until a program changes it.
/// The BIOS stubs of INT 8 and INT 9 (bios.rs) end their interrupt; every other one is a plain `iret`.
pub(super) const DEFAULT_8: u16 = 0x820;
pub(super) const DEFAULT_9: u16 = 0x830;
pub(super) const DEFAULT_IRET: u16 = 0x800;
/// INT 1Ch until a program hooks it: a stub of the host, which may pass it up to a DPMI program (dpmi_irq.rs).
pub(super) const DEFAULT_1C: u16 = 0x1C * 4;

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
    pub slave_mask: u8,
    /// The timer line is being served (set when its interrupt goes in, cleared by the end-of-interrupt write).
    pub in_service: bool,
    /// First vector of the master controller (8 unless an extender remapped it) and the initialisation words to come.
    pub base: u8,
    pub icw_first: bool,
    pub icw_rest: u8,
    pub slave_icw: u8,
    pub speaker: u8,
    pub data: u8,
    pub toggle: u8,
    /// The guest leaves after each IRET because more timer interrupts are waiting.
    pub watching: bool,
}

impl Timer {
    pub fn new() -> Timer {
        Timer { reload: 65536, epoch: cpu::rdtsc(), access: 3, base: 8, ..Timer::default() }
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
    pub(super) fn vector(&mut self, vector: usize) -> (u16, u16) {
        self.guest(0, vector as u16 * 4, 4)
            .map_or((0, 0), |v| (u16::from_le_bytes([v[0], v[1]]), u16::from_le_bytes([v[2], v[3]])))
    }

    /// Did the program take the vector? In protected mode its own interrupt table is in charge: always. A DPMI
    /// program's protected mode handler gets the hardware interrupts of real mode code too.
    pub(super) fn hooked(&mut self, vector: usize, default: u16) -> bool {
        self.machine.protected()
            || self.vector(vector) != (default, BIOS)
            || ((8..16).contains(&vector) && self.pm_irq_handler(vector as u8 - 8).is_some())
    }

    /// Puts one pending interrupt into the guest, if it can take one now.
    pub(super) fn deliver_interrupts(&mut self) {
        let timer = self.hooked(8, DEFAULT_8) || self.hooked(0x1C, DEFAULT_1C);
        // a tick in service holds the next one back, as the controller does
        let free = !self.timer.in_service && self.timer.mask & 1 == 0;
        if timer && free && self.timer.due() > 0 && self.raise(0) {
            self.timer.delivered += 1;
            self.timer.in_service = true;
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
        self.packet_deliver();
        let keyboard = self.hooked(9, DEFAULT_9);
        if keyboard && self.timer.mask & 2 == 0 && !self.keyboard_busy {
            if let Some(&code) = self.scans.front() {
                if self.raise(1) {
                    self.timer.data = code;
                    self.scans.pop_front();
                    self.keyboard_busy = true;
                }
            }
        }
    }

    /// End of interrupt of `line`, or (not specific) of the line with the highest priority that is in service: it
    /// may deliver its next interrupt.
    pub(super) fn pic_eoi(&mut self, line: Option<u8>) {
        let highest = if self.timer.in_service {
            0
        } else if self.keyboard_busy {
            1
        } else if self.packet.in_service {
            IRQ
        } else {
            7
        };
        match line.unwrap_or(highest) {
            0 => self.end_of_tick(),
            1 => self.keyboard_busy = false,
            IRQ => self.packet.in_service = false,
            7 => self.sb_eoi(),
            _ => {}
        }
    }

    /// The end of interrupt of the timer line alone.
    fn end_of_tick(&mut self) {
        self.timer.in_service = false;
        // `next_tick` stopped watching while the tick was in service
        if self.timer.watching && !self.machine.sees_iret() {
            self.machine.watch_iret(true);
        }
    }

    pub(super) fn next_tick(&mut self) {
        // without an IRET exit this may be the inside of the handler: a real controller holds the next tick back
        if self.timer.in_service && !self.machine.sees_iret() {
            self.machine.watch_iret(false);
            return;
        }
        // a protected mode handler of real mode code's ticks is not entered here, but as soon as interrupts are on
        let elsewhere = !self.machine.protected() && self.pm_irq_handler(0).is_some();
        if !elsewhere && self.timer.due() > 0 && self.machine.inject_forced(self.timer.base) {
            self.timer.delivered += 1;
            self.timer.in_service = true;
        } else {
            self.timer.watching = false;
            self.machine.watch_iret(false);
        }
    }

    /// Is the guest waiting for an interrupt that will come (the timer is running)?
    pub(super) fn waiting_for_interrupt(&mut self) -> bool {
        self.machine.interrupt_flag()
            && (self.hooked(8, DEFAULT_8)
                || self.hooked(0x1C, DEFAULT_1C)
                || self.hooked(9, DEFAULT_9)
                || self.hooked(super::sb::IRQ_VECTOR, DEFAULT_IRET)
                || self.packet_listening())
    }

    /// Is an interrupt due that a program asked for (a timer tick, a scan code)?
    pub(super) fn interrupt_due(&mut self) -> bool {
        let timer = self.hooked(8, DEFAULT_8) || self.hooked(0x1C, DEFAULT_1C);
        (timer && !self.timer.in_service && self.timer.mask & 1 == 0 && self.timer.due() > 0)
            || (self.hooked(9, DEFAULT_9) && !self.scans.is_empty() && !self.keyboard_busy)
            || self.sb_irq_due()
            || self.packet_due()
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
        if let Some(value) = self.midi.port_in(port) {
            return value as u32;
        }
        if let Some(value) = self.dma.port_in(port) {
            return value as u32;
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
            0xA1 => self.timer.slave_mask as u32,
            0xA0 => 0, // the slave's in-service register: nothing is served there
            // in-service register (extenders poll it until it is empty): the Sound Blaster line and the network card's among them
            0x20 => {
                u32::from(self.timer.in_service)
                    | u32::from(self.keyboard_busy) << 1
                    | u32::from(self.packet.in_service) << IRQ
                    | u32::from(self.sb.in_service) << 7
            }
            _ => 0xFF,
        }
    }

    pub(super) fn port_out(&mut self, port: u16, value: u32, bytes: u8) {
        if self.vga_out(port, value, bytes) {
            return;
        }
        let byte = value as u8;
        if self.opl_out(port, byte)
            || self.sb_out(port, byte)
            || self.midi.port_out(port, byte)
            || self.dma.port_out(port, byte)
        {
            return;
        }
        let value = value as u8;
        match port {
            0x20 if value & 0x10 != 0 => {
                // ICW1: ICW2 (the vector base), ICW3 if cascaded and ICW4 if asked for follow on port 21h
                self.timer.icw_first = true;
                self.timer.icw_rest = (value & 2 == 0) as u8 + (value & 1);
                self.timer.mask = 0;
            }
            0xA0 if value & 0x10 != 0 => self.timer.slave_icw = 1 + (value & 2 == 0) as u8 + (value & 1),
            // OCW3 (read-register command): the in-service register is the only one modelled
            0x20 if value & 0x18 == 0x08 => {}
            // end of interrupt, specific (the line in the low bits) or not
            0x20 => self.pic_eoi((value & 0x60 == 0x60).then_some(value & 7)),
            0x21 if self.timer.icw_first => {
                // ICW2: the vector base of the controller
                self.timer.base = value & 0xF8;
                self.timer.icw_first = false;
            }
            0x21 if self.timer.icw_rest > 0 => self.timer.icw_rest -= 1,
            0x21 => self.timer.mask = value,
            0xA1 if self.timer.slave_icw > 0 => self.timer.slave_icw -= 1,
            0xA1 => self.timer.slave_mask = value,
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
