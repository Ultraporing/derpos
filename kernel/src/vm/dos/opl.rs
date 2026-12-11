//! AdLib (OPL2, ports 388h/389h): the registers and the two timers that games use to detect the card. A game
//! writes the timer registers and looks at the status port; without the right answers it assumes there is no
//! card. The tone generator is in opl_synth.rs.

use super::{Dos, Host};
use crate::cpu;

#[derive(Default)]
pub struct Opl {
    pub regs: Vec<u8>,
    index: u8,
    status: u8,
    /// Start (TSC) of a running timer 1 and 2.
    timer: [Option<u64>; 2],
    pub synth: super::opl_synth::Synth,
    /// A tone was started since the last look (the host stream must run).
    pub keyed: bool,
}

use alloc::vec::Vec;

/// Microseconds per count of timer 1 and 2.
const UNIT: [u64; 2] = [80, 320];

impl Opl {
    pub fn new() -> Opl {
        Opl { regs: alloc::vec![0; 256], ..Opl::default() }
    }

    fn period_ticks(&self, which: usize) -> u64 {
        let count = 256 - self.regs[2 + which] as u64;
        count * UNIT[which] * cpu::tsc_per_second().max(1) / 1_000_000
    }

    fn write(&mut self, value: u8) {
        let reg = self.index as usize;
        self.regs[reg] = value;
        self.synth.changed(&self.regs, reg);
        // a key-on (or a rhythm instrument struck) starts the host's stream
        if (0xB0..0xB9).contains(&reg) && value & 0x20 != 0 || reg == 0xBD && value & 0x20 != 0 && value & 0x1F != 0 {
            self.keyed = true;
        }
        if reg == 4 {
            if value & 0x80 != 0 {
                self.status = 0; // reset the flags
                return;
            }
            for which in 0..2 {
                let on = value & (1 << which) != 0;
                match (on, self.timer[which].is_some()) {
                    (true, false) => self.timer[which] = Some(cpu::rdtsc()),
                    (false, true) => self.timer[which] = None,
                    _ => {}
                }
            }
        }
    }

    fn read_status(&mut self) -> u8 {
        let now = cpu::rdtsc();
        for which in 0..2 {
            let Some(start) = self.timer[which] else { continue };
            let period = self.period_ticks(which).max(1);
            if now.saturating_sub(start) >= period {
                let masked = self.regs[4] & (0x40 >> which) != 0;
                if !masked {
                    self.status |= 0x80 | (0x40 >> which);
                }
                self.timer[which] = Some(start + (now - start) / period * period);
            }
        }
        self.status
    }
}

impl<H: Host> Dos<H> {
    pub(super) fn opl_in(&mut self, port: u16) -> Option<u32> {
        (port == 0x388).then(|| self.opl.read_status() as u32)
    }

    pub(super) fn opl_out(&mut self, port: u16, value: u8) -> bool {
        match port {
            0x388 => self.opl.index = value,
            0x389 => self.opl.write(value),
            _ => return false,
        }
        true
    }
}
