//! Sound data: a test tone and WAV files.

use alloc::vec::Vec;

/// A sine wave: integer arithmetic only.
pub fn tone(hz: u32, ms: u32, amplitude: i32) -> Vec<i16> {
    let frames = 48 * ms as usize;
    let mut out = Vec::with_capacity(frames * 2);
    for i in 0..frames {
        // phase in 1/65536 of a cycle
        let phase = ((i as u64 * hz as u64 * 65536 / 48000) & 0xFFFF) as i64;
        // a half wave is a parabola: 4 t (1 - t); close enough to a sine for a beep
        let t = phase & 0x7FFF;
        let half = (t * (32768 - t)) >> 13; // 0..32768
        let value = if phase < 32768 { half } else { -half };
        let sample = (value * amplitude as i64 / 32768) as i16;
        out.push(sample);
        out.push(sample);
    }
    out
}

/// Reads a WAV file (PCM, 8 or 16 bit, mono or stereo) and returns interleaved stereo samples and the rate.
pub fn parse_wav(data: &[u8]) -> Result<(Vec<i16>, u32), &'static str> {
    if data.len() < 12 || &data[..4] != b"RIFF" || &data[8..12] != b"WAVE" {
        return Err("not a WAV file");
    }
    let (mut at, mut format, mut samples) = (12, None, None);
    while at + 8 <= data.len() {
        let size = u32::from_le_bytes(data[at + 4..at + 8].try_into().unwrap()) as usize;
        let body = data.get(at + 8..(at + 8).saturating_add(size).min(data.len())).ok_or("damaged WAV file")?;
        match &data[at..at + 4] {
            b"fmt " if body.len() >= 16 => {
                format = Some((
                    u16::from_le_bytes([body[0], body[1]]),
                    u16::from_le_bytes([body[2], body[3]]),
                    u32::from_le_bytes(body[4..8].try_into().unwrap()),
                    u16::from_le_bytes([body[14], body[15]]),
                ))
            }
            b"data" => samples = Some(body),
            _ => {}
        }
        at += 8 + size + (size & 1);
    }
    let ((tag, channels, rate, bits), body) = format.zip(samples).ok_or("damaged WAV file")?;
    if tag != 1 || !(1..=2).contains(&channels) || !(bits == 8 || bits == 16) {
        return Err("only PCM WAV files with 8 or 16 bits and one or two channels are supported");
    }
    let step = bits as usize / 8;
    let values: Vec<i16> = body
        .chunks_exact(step)
        .map(|c| if bits == 16 { i16::from_le_bytes([c[0], c[1]]) } else { ((c[0] as i16) - 128) << 8 })
        .collect();
    let mut out = Vec::with_capacity(values.len() * 2);
    if channels == 1 {
        values.iter().for_each(|&v| out.extend_from_slice(&[v, v]));
    } else {
        out.extend_from_slice(&values[..values.len() / 2 * 2]);
    }
    Ok((out, rate))
}

/// A WAV file of interleaved 16-bit stereo samples at `rate`.
pub fn wav_file(samples: &[i16], rate: u32) -> Vec<u8> {
    let data = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + data as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&2u16.to_le_bytes()); // stereo
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * 4).to_le_bytes());
    out.extend_from_slice(&4u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data.to_le_bytes());
    samples.iter().for_each(|s| out.extend_from_slice(&s.to_le_bytes()));
    out
}

/// A written WAV file reads back the same; a hostile one (a size past the end) is cut, not trusted.
pub fn selftest() -> bool {
    let samples = [1i16, -2, 300, -400, i16::MAX, i16::MIN];
    let file = wav_file(&samples, 48_000);
    let back = parse_wav(&file);
    let mut hostile = file.clone();
    hostile[40..44].copy_from_slice(&u32::MAX.to_le_bytes());
    file.len() == 44 + 12
        && back.is_ok_and(|(s, r)| s == samples && r == 48_000)
        && parse_wav(&hostile).is_ok_and(|(s, _)| s == samples)
        && parse_wav(&file[..30]).is_err()
}
