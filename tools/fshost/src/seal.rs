//! Finding the checksummed structures of an image, to make the checksums right again after damaging them.

use crate::disk::Disk;

#[derive(Clone, Copy)]
pub struct Sealed {
    pub lba: u64,
    pub length: usize,
    kind: Kind,
}

#[derive(Clone, Copy)]
enum Kind {
    Btrfs,
    Xfs(usize),
    Apfs,
}

fn xfs_sum(data: &[u8], at: usize) -> u32 {
    let crc = crate::crc32c::update(!0, &data[..at]);
    let crc = crate::crc32c::update(crc, &[0; 4]);
    !crate::crc32c::update(crc, &data[at + 4..])
}

fn fletcher(data: &[u8]) -> u64 {
    const MOD: u64 = 0xFFFF_FFFF;
    let (mut low, mut high) = (0u64, 0u64);
    for word in data[8..].chunks_exact(4) {
        low = (low + u64::from(u32::from_le_bytes(word.try_into().unwrap()))) % MOD;
        high = (high + low) % MOD;
    }
    let first = MOD - (low + high) % MOD;
    first | (MOD - (low + first) % MOD) << 32
}

fn valid(data: &[u8], kind: Kind) -> bool {
    let at = |i: usize| u32::from_le_bytes(data[i..i + 4].try_into().unwrap());
    match kind {
        Kind::Btrfs => at(0) != 0 && at(0) == crate::crc32c::crc32c(&data[32..]),
        Kind::Xfs(offset) => at(offset) != 0 && at(offset) == xfs_sum(data, offset),
        Kind::Apfs => u64::from_le_bytes(data[..8].try_into().unwrap()) == fletcher(data) && at(0) != 0,
    }
}

impl Sealed {
    /// The same for structures of one sort, by the magic number where there is one.
    pub fn sort(&self, disk: &mut Disk) -> [u8; 8] {
        let mut data = vec![0; self.length];
        let _ = disk.read(self.lba, &mut data);
        let magic: &[u8] = match self.kind {
            // the tree (owner) and the level
            Kind::Btrfs if self.length > 4096 || data[64..72] != *b"_BHRfS_M" => &[data[88], data[100]],
            Kind::Btrfs => b"super",
            Kind::Xfs(32 | 100) if data[..2] == *b"IN" => b"IN",
            Kind::Xfs(_) => &data[..4],
            Kind::Apfs => &data[24..29],
        };
        let mut out = [0; 8];
        out[..magic.len()].copy_from_slice(magic);
        out
    }

    pub fn seal(&self, disk: &mut Disk) {
        let mut data = vec![0; self.length];
        let _ = disk.read(self.lba, &mut data);
        match self.kind {
            Kind::Btrfs => {
                let sum = crate::crc32c::crc32c(&data[32..]);
                data[0..4].copy_from_slice(&sum.to_le_bytes());
            }
            Kind::Xfs(at) => {
                let sum = xfs_sum(&data, at);
                data[at..at + 4].copy_from_slice(&sum.to_le_bytes());
            }
            Kind::Apfs => {
                let sum = fletcher(&data);
                data[..8].copy_from_slice(&sum.to_le_bytes());
            }
        }
        disk.patch(self.lba, &data);
    }
}

/// All structures whose checksum is right. HFS+ has none.
pub fn find(disk: &mut Disk, fs: &str) -> Vec<Sealed> {
    let kinds: &[(usize, Kind)] = match fs {
        "btrfs" => &[(4096, Kind::Btrfs), (16384, Kind::Btrfs)],
        "apfs" => &[(4096, Kind::Apfs)],
        "xfs" => &[
            (512, Kind::Xfs(224)),
            (512, Kind::Xfs(216)),
            (512, Kind::Xfs(312)),
            (512, Kind::Xfs(32)),
            (512, Kind::Xfs(100)),
            (4096, Kind::Xfs(52)),
            (4096, Kind::Xfs(64)),
            (4096, Kind::Xfs(4)),
            (4096, Kind::Xfs(12)),
            // the trees of volumes with smaller blocks
            (1024, Kind::Xfs(52)),
            (1024, Kind::Xfs(64)),
            (2048, Kind::Xfs(52)),
            (2048, Kind::Xfs(64)),
        ],
        _ => &[],
    };
    let mut out: Vec<Sealed> = Vec::new();
    for lba in disk.used() {
        for &(length, kind) in kinds {
            let mut data = vec![0; length];
            let _ = disk.read(lba, &mut data);
            if valid(&data, kind) {
                out.push(Sealed { lba, length, kind });
                break;
            }
        }
    }
    out
}
