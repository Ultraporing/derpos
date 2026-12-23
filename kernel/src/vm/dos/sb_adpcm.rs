//! The Creative ADPCM formats of the Sound Blaster's 8-bit transfers: 4, 2.6 and 2 bits per sample. A byte holds two,
//! three or four codes; each moves the reference sample by a step that grows and shrinks with the codes before it
//! (the step tables of the DSP as DOS sound libraries and emulators know them).

/// How the bytes of a transfer are packed.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Packing {
    Four,
    Three,
    Two,
}

/// The state of one transfer: the reference sample, the step, and what of the last byte is still to be heard.
pub struct Adpcm {
    packing: Packing,
    reference: u8,
    scale: u8,
    /// The first byte of the transfer is the reference sample itself.
    pub want_reference: bool,
    samples: [u8; 4],
    at: usize,
    count: usize,
}

#[rustfmt::skip]
const STEP4: [i8; 64] = [
    0, 1, 2, 3, 4, 5, 6, 7, 0, -1, -2, -3, -4, -5, -6, -7,
    1, 3, 5, 7, 9, 11, 13, 15, -1, -3, -5, -7, -9, -11, -13, -15,
    2, 6, 10, 14, 18, 22, 26, 30, -2, -6, -10, -14, -18, -22, -26, -30,
    4, 12, 20, 28, 36, 44, 52, 60, -4, -12, -20, -28, -36, -44, -52, -60,
];
#[rustfmt::skip]
const ADJUST4: [u8; 64] = [
    0, 0, 0, 0, 0, 16, 16, 16, 0, 0, 0, 0, 0, 16, 16, 16,
    240, 0, 0, 0, 0, 16, 16, 16, 240, 0, 0, 0, 0, 16, 16, 16,
    240, 0, 0, 0, 0, 16, 16, 16, 240, 0, 0, 0, 0, 16, 16, 16,
    240, 0, 0, 0, 0, 0, 0, 0, 240, 0, 0, 0, 0, 0, 0, 0,
];
#[rustfmt::skip]
const STEP3: [i8; 40] = [
    0, 1, 2, 3, 0, -1, -2, -3, 1, 3, 5, 7, -1, -3, -5, -7,
    2, 6, 10, 14, -2, -6, -10, -14, 4, 12, 20, 28, -4, -12, -20, -28,
    5, 15, 25, 35, -5, -15, -25, -35,
];
#[rustfmt::skip]
const ADJUST3: [u8; 40] = [
    0, 0, 0, 8, 0, 0, 0, 8, 248, 0, 0, 8, 248, 0, 0, 8,
    248, 0, 0, 8, 248, 0, 0, 8, 248, 0, 0, 8, 248, 0, 0, 8,
    248, 0, 0, 0, 248, 0, 0, 0,
];
#[rustfmt::skip]
const STEP2: [i8; 24] = [
    0, 1, 0, -1, 1, 3, -1, -3, 2, 6, -2, -6, 4, 12, -4, -12,
    8, 24, -8, -24, 16, 48, -16, -48,
];
#[rustfmt::skip]
const ADJUST2: [u8; 24] = [
    0, 4, 0, 4, 252, 4, 252, 4, 252, 4, 252, 4, 252, 4, 252, 4,
    252, 4, 252, 4, 252, 0, 252, 0,
];

impl Adpcm {
    pub fn new(packing: Packing, want_reference: bool) -> Adpcm {
        Adpcm { packing, reference: 0x80, scale: 0, want_reference, samples: [0; 4], at: 0, count: 0 }
    }

    /// The next decoded sample of the last byte, unsigned as the DAC takes it.
    pub fn pop(&mut self) -> Option<u8> {
        let sample = *self.samples.get(self.at).filter(|_| self.at < self.count)?;
        self.at += 1;
        Some(sample)
    }

    pub fn empty(&self) -> bool {
        self.at >= self.count
    }

    pub fn feed(&mut self, byte: u8) {
        self.at = 0;
        if core::mem::take(&mut self.want_reference) {
            (self.reference, self.scale) = (byte, 0);
            self.samples[0] = byte;
            self.count = 1;
            return;
        }
        let codes: &[u8] = match self.packing {
            Packing::Four => &[byte >> 4, byte & 15],
            Packing::Three => &[byte >> 5, byte >> 2 & 7, (byte & 3) << 1],
            Packing::Two => &[byte >> 6, byte >> 4 & 3, byte >> 2 & 3, byte & 3],
        };
        let (steps, adjust): (&[i8], &[u8]) = match self.packing {
            Packing::Four => (&STEP4, &ADJUST4),
            Packing::Three => (&STEP3, &ADJUST3),
            Packing::Two => (&STEP2, &ADJUST2),
        };
        for (n, &code) in codes.iter().enumerate() {
            let at = (code as usize + self.scale as usize).min(steps.len() - 1);
            self.reference = (self.reference as i32 + steps[at] as i32).clamp(0, 255) as u8;
            self.scale = self.scale.wrapping_add(adjust[at]);
            self.samples[n] = self.reference;
        }
        self.count = codes.len();
    }
}
