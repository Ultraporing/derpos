//! AES-XTS (IEEE 1619), the mode of encrypted disks (LUKS, BitLocker): each sector is encrypted on its own, and each
//! block in it differently. Sectors must be a multiple of 16 bytes (no ciphertext stealing).

use super::aes::{Aes, BLOCK};

pub struct Xts {
    data: Aes,
    tweak: Aes,
}

impl Xts {
    /// The key is both AES keys in a row: 32 bytes (AES-128) or 64 bytes (AES-256).
    pub fn new(key: &[u8]) -> Option<Xts> {
        if !matches!(key.len(), 32 | 64) {
            return None;
        }
        let (data, tweak) = key.split_at(key.len() / 2);
        Some(Xts { data: Aes::new(data)?, tweak: Aes::new(tweak)? })
    }

    fn sector(&self, number: u128, data: &mut [u8], encrypt: bool) -> bool {
        let (blocks, rest) = data.as_chunks_mut::<BLOCK>();
        if !rest.is_empty() {
            return false;
        }
        let mut first = [number.to_le_bytes()];
        self.tweak.encrypt_blocks(&mut first);
        let mut tweak = u128::from_le_bytes(first[0]);
        // in batches, so that the vector registers are saved once for many blocks
        for batch in blocks.chunks_mut(32) {
            let mut tweaks = [0u128; 32];
            for (block, t) in batch.iter_mut().zip(tweaks.iter_mut()) {
                *t = tweak;
                *block = (u128::from_le_bytes(*block) ^ tweak).to_le_bytes();
                // times x in GF(2^128)
                tweak = tweak << 1 ^ 0x87 * (tweak >> 127);
            }
            if encrypt {
                self.data.encrypt_blocks(batch);
            } else {
                self.data.decrypt_blocks(batch);
            }
            for (block, t) in batch.iter_mut().zip(tweaks) {
                *block = (u128::from_le_bytes(*block) ^ t).to_le_bytes();
            }
        }
        true
    }

    /// Encrypts the sector with this number in place; false if its length is not a multiple of 16.
    pub fn encrypt(&self, number: u128, data: &mut [u8]) -> bool {
        self.sector(number, data, true)
    }

    pub fn decrypt(&self, number: u128, data: &mut [u8]) -> bool {
        self.sector(number, data, false)
    }
}

/// IEEE 1619 vector 1, and a 4 KiB sector there and back with a 256 bit key.
pub fn selftest() -> bool {
    let Some(xts) = Xts::new(&[0; 32]) else { return false };
    let mut data = [0u8; 32];
    let expected: [u128; 2] = [0x917cf69ebd68b2ec9b9fe9a3eadda692, 0xcd43d2f59598ed858c02c2652fbf922e];
    let known = xts.encrypt(0, &mut data)
        && data[..16] == expected[0].to_be_bytes()
        && data[16..] == expected[1].to_be_bytes()
        && xts.decrypt(0, &mut data)
        && data == [0; 32];
    let key: [u8; 64] = core::array::from_fn(|i| i as u8);
    let Some(xts) = Xts::new(&key) else { return false };
    let plain: [u8; 4096] = core::array::from_fn(|i| (i * 7) as u8);
    let mut sector = plain;
    let there = xts.encrypt(5, &mut sector) && sector != plain;
    let mut other = sector;
    let wrong_number = xts.decrypt(6, &mut other) && other != plain;
    known && there && wrong_number && xts.decrypt(5, &mut sector) && sector == plain && !xts.encrypt(0, &mut [0; 17])
}
