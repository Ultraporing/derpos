//! The MIDI port of the Sound Blaster 16: an MPU-401 at 330h (data) and 331h (status and command) as games use it,
//! in UART mode. What arrives is played by `midi_synth.rs`; so is what the DSP sends (commands 34h-38h, `sb.rs`).
//! Nothing is received from outside, and the MPU's sequencer of intelligent mode is not there.

use super::midi_synth::{Port, Synth};

const DATA: u16 = 0x330;
const COMMAND: u16 = 0x331;
const ACK: u8 = 0xFE;
const RESET: u8 = 0xFF;
const UART: u8 = 0x3F;
/// Status bit 7: there is nothing to read. Bit 6 (the card cannot take a byte yet) is never set.
const NO_DATA: u8 = 0x80;

#[derive(Default)]
pub struct Midi {
    pub synth: Synth,
    uart: bool,
    /// The acknowledge that waits to be read.
    answer: Option<u8>,
}

impl Midi {
    pub fn port_in(&mut self, port: u16) -> Option<u8> {
        match port {
            DATA => Some(self.answer.take().unwrap_or(0xFF)),
            COMMAND => Some(0x3F | if self.answer.is_none() { NO_DATA } else { 0 }),
            _ => None,
        }
    }

    pub fn port_out(&mut self, port: u16, value: u8) -> bool {
        match port {
            DATA if self.uart => self.synth.receive(Port::Mpu, value),
            DATA => {} // data of an intelligent mode command: there is none
            // the UART mode knows the reset only, and does not acknowledge it
            COMMAND if self.uart => {
                if value == RESET {
                    self.uart = false;
                    self.synth.silence();
                    self.synth.restart(Port::Mpu);
                }
            }
            COMMAND => {
                self.uart = value == UART;
                self.answer = Some(ACK);
            }
            _ => return false,
        }
        true
    }
}
