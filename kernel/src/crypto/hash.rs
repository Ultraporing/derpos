//! The hash functions that signatures name, picked at run time.

use super::sha256::sha256;
use super::sha512::{sha384, sha512};
use alloc::vec::Vec;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Hash {
    Sha256,
    Sha384,
    Sha512,
}

impl Hash {
    pub fn len(self) -> usize {
        match self {
            Hash::Sha256 => 32,
            Hash::Sha384 => 48,
            Hash::Sha512 => 64,
        }
    }

    pub fn digest(self, data: &[u8]) -> Vec<u8> {
        match self {
            Hash::Sha256 => sha256(data).to_vec(),
            Hash::Sha384 => sha384(data).to_vec(),
            Hash::Sha512 => sha512(data).to_vec(),
        }
    }

    /// The DigestInfo prefix of PKCS#1 v1.5 signatures.
    pub fn prefix(self) -> &'static [u8] {
        match self {
            Hash::Sha256 => super::rsa::SHA256_PREFIX,
            Hash::Sha384 => super::rsa::SHA384_PREFIX,
            Hash::Sha512 => super::rsa::SHA512_PREFIX,
        }
    }
}
