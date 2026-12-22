//! The sample formats of `WAVEFORMATEX` (and `WAVEFORMATEXTENSIBLE`) and their conversion to the mixer's 16-bit stereo.
//! All of it comes from the program: the description is checked once, the samples are only read as numbers.

use alloc::vec::Vec;

const PCM: u16 = 1;
const FLOAT: u16 = 3;
const EXTENSIBLE: u16 = 0xFFFE;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Format {
    pub rate: u32,
    pub channels: u16,
    pub bits: u16,
    pub float: bool,
}

impl Format {
    /// Bytes of one frame.
    pub fn block(&self) -> usize {
        self.channels as usize * self.bits as usize / 8
    }

    /// From the bytes of a `WAVEFORMATEX` (18 bytes) or `WAVEFORMATEXTENSIBLE` (40): PCM of 8, 16, 24 or 32 bits or
    /// 32-bit float, mono or stereo, at 4 to 192 kHz.
    pub fn parse(data: &[u8]) -> Option<Format> {
        let word = |at: usize| Some(u16::from_le_bytes([*data.get(at)?, *data.get(at + 1)?]));
        let dword = |at: usize| Some(word(at)? as u32 | (word(at + 2)? as u32) << 16);
        let (mut tag, channels, rate, bits) = (word(0)?, word(2)?, dword(4)?, word(14)?);
        if tag == EXTENSIBLE {
            // the sub format is a GUID whose first word is the tag
            tag = word(24).filter(|_| word(16).is_some_and(|size| size >= 22))?;
        }
        let float = tag == FLOAT;
        let known = match tag {
            PCM => matches!(bits, 8 | 16 | 24 | 32),
            FLOAT => bits == 32,
            _ => false,
        };
        (known && matches!(channels, 1 | 2) && (4000..=192_000).contains(&rate)).then_some(Format {
            rate,
            channels,
            bits,
            float,
        })
    }

    /// Converts whole frames of `data` to interleaved 16-bit stereo, appended to `out`.
    pub fn convert(&self, data: &[u8], out: &mut Vec<i16>) {
        let bytes = self.bits as usize / 8;
        let sample = |s: &[u8]| match (self.bits, self.float) {
            (8, _) => (s[0] as i16 - 128) << 8,
            (16, _) => i16::from_le_bytes([s[0], s[1]]),
            (24, _) => i16::from_le_bytes([s[1], s[2]]),
            (32, false) => i16::from_le_bytes([s[2], s[3]]),
            // `as` saturates, and a NaN becomes 0
            _ => (f32::from_le_bytes([s[0], s[1], s[2], s[3]]) * 32767.0) as i16,
        };
        for frame in data.chunks_exact(self.block()) {
            let left = sample(&frame[..bytes]);
            let right = if self.channels == 2 { sample(&frame[bytes..]) } else { left };
            out.extend_from_slice(&[left, right]);
        }
    }
}

/// Checks of the parsing and the conversion, for `selftest`.
pub(super) fn selftest() -> bool {
    let description = |tag: u16, channels: u16, rate: u32, bits: u16| {
        let mut d = Vec::new();
        d.extend_from_slice(&tag.to_le_bytes());
        d.extend_from_slice(&channels.to_le_bytes());
        d.extend_from_slice(&rate.to_le_bytes());
        d.resize(14, 0);
        d.extend_from_slice(&bits.to_le_bytes());
        d.resize(18, 0);
        d
    };
    let converted = |f: Format, data: &[u8]| {
        let mut out = Vec::new();
        f.convert(data, &mut out);
        out
    };
    let parse = |tag, channels, rate, bits| Format::parse(&description(tag, channels, rate, bits));
    let (Some(byte), Some(float), Some(wide)) = (parse(1, 1, 22050, 8), parse(3, 2, 48000, 32), parse(1, 2, 44100, 24))
    else {
        return false;
    };
    let floats: Vec<u8> = [2.0f32, f32::NAN].iter().flat_map(|f| f.to_le_bytes()).collect();
    converted(byte, &[0, 128, 255]) == [-32768, -32768, 0, 0, 32512, 32512]
        && converted(float, &floats) == [32767, 0]
        && converted(wide, &[9, 1, 2, 9, 3, 4, 9]) == [0x0201, 0x0403]
        && parse(1, 6, 48000, 16).is_none()
        && parse(1, 0, 48000, 16).is_none()
        && parse(1, 2, 1, 16).is_none()
        && parse(2, 2, 48000, 16).is_none()
        && Format::parse(&[1, 0, 2]).is_none()
        && Format::parse(&description(0xFFFE, 2, 48000, 16)).is_none()
}
