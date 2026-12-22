//! The Sound Blaster 16's mixer (index 224h, data 225h): IRQ and DMA set-up and interrupt status, and the master,
//! voice and FM volumes, in the registers of the SB16 (30h-35h) and of the SB Pro (22h, 04h, 26h).

use super::sb::Sb;

/// The mixer registers kept (volumes and the rest are stored, IRQ/DMA/status are computed).
const REGISTERS: usize = 0x50;

impl Sb {
    pub(super) fn pro_stereo(&self) -> bool {
        self.mixer.get(0x0E).is_some_and(|r| r & 2 != 0)
    }

    pub(super) fn mixer_read(&mut self) -> u8 {
        match self.mixer_index {
            0x80 => 0x04,        // IRQ 7
            0x81 => 0x02 | 0x20, // DMA 1 and 5
            0x82 => self.line as u8 | (self.line16 as u8) << 1,
            i => self.mixer.get(i as usize).copied().unwrap_or(0),
        }
    }

    pub(super) fn mixer_write(&mut self, value: u8) {
        if self.mixer.is_empty() {
            self.mixer_reset();
        }
        let index = self.mixer_index;
        let m = &mut self.mixer;
        match index {
            0x00 => self.mixer_reset(),
            // SB Pro master, voice and FM: left and right nibbles, kept in step with the SB16 registers
            0x22 | 0x04 | 0x26 => {
                let at = match index {
                    0x22 => 0x30,
                    0x04 => 0x32,
                    _ => 0x34,
                };
                m[index as usize] = value;
                m[at] = value & 0xF0 | 0x08;
                m[at + 1] = value << 4 | 0x08;
            }
            i => {
                if let Some(register) = m.get_mut(i as usize) {
                    *register = value;
                }
            }
        }
    }

    /// The SB16 defaults: master, voice and FM at 24 of 31, the rest off.
    fn mixer_reset(&mut self) {
        self.mixer.clear();
        self.mixer.resize(REGISTERS, 0);
        for pro in [0x22, 0x04, 0x26] {
            self.mixer[pro] = 0xCC;
        }
        self.mixer[0x30..0x36].fill(0xC0);
    }

    /// A source's gain per side in 1/1024: master (30h/31h) times the source (5 bits each) at register `source`. Full
    /// until the program touches the mixer.
    fn gain_of(&self, source: usize) -> [i32; 2] {
        let Some(r) = self.mixer.get(0x30..0x36) else { return [1024; 2] };
        let side = |master: u8, voice: u8| (master >> 3) as i32 * (voice >> 3) as i32 * 1024 / (31 * 31);
        [side(r[0], r[source - 0x30]), side(r[1], r[source - 0x30 + 1])]
    }

    /// The digital output's gain (voice, 32h/33h).
    pub(super) fn gain(&self) -> [i32; 2] {
        self.gain_of(0x32)
    }

    /// The AdLib's gain (FM, 34h/35h).
    pub(super) fn fm_gain(&self) -> [i32; 2] {
        self.gain_of(0x34)
    }
}
