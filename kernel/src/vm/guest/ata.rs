//! The ATA commands of a disk behind `ahci.rs`: what a register FIS asks for and the answer to IDENTIFY DEVICE. Uses
//! nothing of the kernel, so `derptool` tests it.

use alloc::format;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Command {
    Read {
        sector: u64,
        count: u32,
    },
    Write {
        sector: u64,
        count: u32,
    },
    Identify,
    /// Flush, power and feature settings: the changes live in memory, so there is nothing to do.
    Nothing,
    /// Not offered, or outside the disk.
    Abort,
}

/// The command of a host to device register FIS, for a disk of `sectors`.
pub fn decode(fis: &[u8; 20], sectors: u64) -> Command {
    let low = u64::from(u32::from_le_bytes([fis[4], fis[5], fis[6], 0]));
    let high = u64::from(u32::from_le_bytes([fis[8], fis[9], fis[10], 0]));
    let count = u32::from(u16::from_le_bytes([fis[12], fis[13]]));
    // 28 bit commands: four more address bits in the device register and a count of one byte, 0 meaning 256
    let short = (low | u64::from(fis[7] & 0xF) << 24, if count & 0xFF == 0 { 256 } else { count & 0xFF });
    let long = (low | high << 24, if count == 0 { 65536 } else { count });
    let inside = |(sector, count): (u64, u32)| sector.checked_add(count.into()).is_some_and(|end| end <= sectors);
    let lba = fis[7] & 0x40 != 0;
    let (address, write) = match fis[2] {
        0x20 | 0x21 | 0xC8 | 0xC9 | 0xC4 => (short, false),
        0x30 | 0x31 | 0xCA | 0xCB | 0xC5 => (short, true),
        0x24 | 0x25 | 0x29 => (long, false),
        0x34 | 0x35 | 0x39 | 0x3D => (long, true),
        0x40..=0x42 => {
            // verify: no data moves
            let address = if fis[2] == 0x42 { long } else { short };
            return if inside(address) { Command::Nothing } else { Command::Abort };
        }
        0xEC => return Command::Identify,
        // initialize parameters, recalibrate, standby and idle, flush, set features and set multiple
        0x10 | 0x91 | 0xC6 | 0xE0..=0xE3 | 0xE5..=0xE7 | 0xEA | 0xEF => return Command::Nothing,
        _ => return Command::Abort,
    };
    if !lba || !inside(address) {
        return Command::Abort;
    }
    let (sector, count) = address;
    if write { Command::Write { sector, count } } else { Command::Read { sector, count } }
}

/// The 512 bytes of IDENTIFY DEVICE for the disk on `port`.
pub fn identify(port: usize, sectors: u64) -> [u8; 512] {
    let mut words = [0u16; 256];
    // ATA strings have their two bytes per word swapped
    let mut text = |first: usize, length: usize, value: &str| {
        let mut bytes = value.bytes().chain(core::iter::repeat(b' '));
        for word in &mut words[first..first + length] {
            *word = u16::from_be_bytes([bytes.next().unwrap_or(b' '), bytes.next().unwrap_or(b' ')]);
        }
    };
    text(10, 10, &format!("DERPVM{port}"));
    text(23, 4, "1.0");
    text(27, 20, "DerpOS virtual disk");
    let small = sectors.min(0x0FFF_FFFF) as u32;
    for (at, value) in [
        (0, 0x0040),
        (1, 16383),
        (3, 16),
        (6, 63),
        (47, 0x8010),
        (49, 0x0300), // LBA and DMA
        (50, 0x4000),
        (53, 0x0006),
        (60, small as u16),
        (61, (small >> 16) as u16),
        (63, 0x0007),
        (64, 0x0003),
        (65, 120),
        (66, 120),
        (67, 120),
        (68, 120),
        (76, 0x0006), // SATA 1.5 and 3 Gbit/s, no command queueing
        (80, 0x01F0),
        (82, 0x0020), // write cache
        (83, 0x7400), // 48 bit addresses and flush
        (84, 0x4000),
        (85, 0x0020),
        (86, 0x3400),
        (87, 0x4000),
        (88, 0x207F), // Ultra DMA up to mode 6, mode 5 chosen
        (106, 0x4000),
        (217, 1), // not rotating
    ] {
        words[at] = value;
    }
    for i in 0..4 {
        words[100 + i] = (sectors >> (16 * i)) as u16;
    }
    let mut out = [0; 512];
    for (bytes, word) in out.chunks_exact_mut(2).zip(words) {
        bytes.copy_from_slice(&word.to_le_bytes());
    }
    // the integrity word: all 512 bytes sum to zero
    out[510] = 0xA5;
    out[511] = out[..511].iter().fold(0u8, |sum, &b| sum.wrapping_sub(b));
    out
}
