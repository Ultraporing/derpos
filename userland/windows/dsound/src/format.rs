//! What DirectSound buffers hold: the `WAVEFORMATEX` of the program.

/// The fields of a `WAVEFORMATEX` that matter.
#[derive(Clone, Copy)]
pub struct Format {
    pub rate: u32,
    pub channels: u16,
    pub bits: u16,
}

impl Format {
    pub fn block(&self) -> u32 {
        self.channels as u32 * self.bits as u32 / 8
    }

    /// PCM of 8 or 16 bits, mono or stereo, also as `WAVEFORMATEXTENSIBLE`.
    ///
    /// # Safety
    /// `at` is null or a `WAVEFORMATEX` of the program.
    pub unsafe fn read(at: *const u8) -> Option<Format> {
        if at.is_null() {
            return None;
        }
        // SAFETY: 16 bytes every description has; an extensible one says that it is longer
        let word = |o: usize| unsafe { core::ptr::read_unaligned(at.add(o) as *const u16) };
        let (mut tag, channels, bits) = (word(0), word(2), word(14));
        let rate = word(4) as u32 | (word(6) as u32) << 16;
        if tag == 0xFFFE && word(16) >= 22 {
            tag = word(24);
        }
        let known = tag == 1 && matches!(channels, 1 | 2) && matches!(bits, 8 | 16);
        (known && (100..=200_000).contains(&rate)).then_some(Format { rate, channels, bits })
    }

    /// The `WAVEFORMATEX`, which is nine 16 bit words.
    pub fn words(&self) -> [u16; 9] {
        let block = self.block();
        let average = self.rate * block;
        let (rate, rate_high) = (self.rate as u16, (self.rate >> 16) as u16);
        let (average, average_high) = (average as u16, (average >> 16) as u16);
        [1, self.channels, rate, rate_high, average, average_high, block as u16, self.bits, 0]
    }
}
