//! The FSAVE form of the x87 registers, which Linux puts in front of the FXSAVE image of an i386 signal frame
//! (`struct _fpstate_32`): control, status and full tag word, the last instruction and operand, the eight registers,
//! and a status word with a magic of 0 that says an FXSAVE image follows.

use crate::cpu::{USER_DATA, USER32_CODE};

pub(super) const SIZE: usize = 112;
/// The registers: 10 bytes each here, 16 in FXSAVE.
const REGISTERS: usize = 28;
const FX_REGISTERS: usize = 32;

fn word(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

/// The tag FSAVE has for a register that holds a value: 0 valid, 1 zero, 2 special.
fn tag(register: &[u8]) -> u32 {
    let exponent = word(register, 8) & 0x7FFF;
    let significand = u64::from_le_bytes(register[..8].try_into().unwrap());
    match exponent {
        0x7FFF => 2,
        0 if significand == 0 => 1,
        0 => 2,
        _ if significand >> 63 != 0 => 0,
        _ => 2,
    }
}

pub(super) fn from_fxsave(image: &[u8]) -> [u8; SIZE] {
    let mut out = [0u8; SIZE];
    let mut put = |at: usize, value: u32| out[at..at + 4].copy_from_slice(&value.to_le_bytes());
    let (control, status) = (word(image, 0), word(image, 2));
    let top = (status >> 11 & 7) as usize;
    // FXSAVE keeps one bit per physical register; FSAVE two, after what the register holds
    let tags = (0..8).fold(0u32, |tags, physical| {
        let at = FX_REGISTERS + 16 * ((physical + 8 - top) & 7);
        let value = if image[4] >> physical & 1 == 0 { 3 } else { tag(&image[at..at + 10]) };
        tags | value << (2 * physical)
    });
    put(0, 0xFFFF_0000 | control as u32);
    put(4, 0xFFFF_0000 | status as u32);
    put(8, 0xFFFF_0000 | tags);
    put(12, u32::from_le_bytes(image[8..12].try_into().unwrap()));
    put(16, USER32_CODE as u32 | (word(image, 6) as u32 & 0x7FF) << 16);
    put(20, u32::from_le_bytes(image[16..20].try_into().unwrap()));
    put(24, 0xFFFF_0000 | USER_DATA as u32);
    for i in 0..8 {
        let from = FX_REGISTERS + 16 * i;
        out[REGISTERS + 10 * i..][..10].copy_from_slice(&image[from..from + 10]);
    }
    out[108..110].copy_from_slice(&status.to_le_bytes());
    out
}

/// Takes the x87 registers of `legacy` into an FXSAVE image.
pub(super) fn into_fxsave(legacy: &[u8; SIZE], image: &mut [u8]) {
    image[0..4].copy_from_slice(&[legacy[0], legacy[1], legacy[4], legacy[5]]);
    let tags = word(legacy, 8);
    image[4] = (0..8).fold(0, |used, i| used | u8::from(tags >> (2 * i) & 3 != 3) << i);
    image[5] = 0;
    image[6..8].copy_from_slice(&(word(legacy, 18) & 0x7FF).to_le_bytes());
    // the upper halves of the 64 bit addresses are 0 for a 32 bit program
    image[8..24].fill(0);
    image[8..12].copy_from_slice(&legacy[12..16]);
    image[16..20].copy_from_slice(&legacy[20..24]);
    for i in 0..8 {
        let to = FX_REGISTERS + 16 * i;
        image[to..to + 10].copy_from_slice(&legacy[REGISTERS + 10 * i..][..10]);
    }
}
