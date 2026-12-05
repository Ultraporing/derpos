//! HMAC-SHA256 (RFC 2104, vectors in RFC 4231).

use super::sha256::{Sha256, sha256};

#[derive(Clone)]
pub struct HmacSha256 {
    inner: Sha256,
    outer: Sha256,
}

impl HmacSha256 {
    pub fn new(key: &[u8]) -> Self {
        let mut block = [0u8; Sha256::BLOCK];
        if key.len() > block.len() {
            block[..32].copy_from_slice(&sha256(key));
        } else {
            block[..key.len()].copy_from_slice(key);
        }
        let (mut inner, mut outer) = (Sha256::new(), Sha256::new());
        inner.update(&block.map(|b| b ^ 0x36));
        outer.update(&block.map(|b| b ^ 0x5C));
        Self { inner, outer }
    }

    pub fn update(&mut self, data: &[u8]) {
        self.inner.update(data);
    }

    pub fn finish(mut self) -> [u8; 32] {
        self.outer.update(&self.inner.finish());
        self.outer.finish()
    }

    /// Compares against a full 32-byte tag without stopping at the first
    /// difference, so the time taken does not reveal where it is.
    pub fn verify(self, tag: &[u8]) -> bool {
        let own = self.finish();
        let difference = own.iter().zip(tag).fold(0, |d, (a, b)| d | (a ^ b));
        tag.len() == own.len() && core::hint::black_box(difference) == 0
    }
}

pub fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut mac = HmacSha256::new(key);
    mac.update(data);
    mac.finish()
}
