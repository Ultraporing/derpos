//! PPM reading and PNG writing for screenshots.

use super::*;

/// Parses a binary PPM (P6); None while the file is missing or incomplete.
pub fn read_ppm(data: &[u8]) -> Option<(usize, usize, Vec<u8>)> {
    let mut pos = 0;
    let mut lines = Vec::new();
    while lines.len() < 3 {
        let nl = data.get(pos..)?.iter().position(|&b| b == b'\n')?;
        lines.push(&data[pos..pos + nl]);
        pos += nl + 1;
    }
    let size = std::str::from_utf8(lines[1]).ok()?;
    let mut it = size.split_whitespace();
    let w: usize = it.next()?.parse().ok()?;
    let h: usize = it.next()?.parse().ok()?;
    let rgb = data[pos..].to_vec();
    if w == 0 || h == 0 || rgb.len() < w * h * 3 {
        return None;
    }
    Some((w, h, rgb))
}

fn crc32(data: &[u8]) -> u32 {
    static TABLE: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
    let t = TABLE.get_or_init(|| {
        let mut t = [0u32; 256];
        for (i, e) in t.iter_mut().enumerate() {
            let mut c = i as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            }
            *e = c;
        }
        t
    });
    !data.iter().fold(!0u32, |c, &b| t[((c ^ b as u32) & 0xFF) as usize] ^ (c >> 8))
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend((data.len() as u32).to_be_bytes());
    let mut body = kind.to_vec();
    body.extend_from_slice(data);
    out.extend_from_slice(&body);
    out.extend(crc32(&body).to_be_bytes());
}

/// Encodes 8-bit RGB as PNG (filter 0, deflate with the fixed Huffman code).
pub fn encode_png(w: usize, h: usize, rgb: &[u8]) -> Vec<u8> {
    let mut rows = Vec::with_capacity((w * 3 + 1) * h);
    for y in 0..h {
        rows.push(0);
        rows.extend_from_slice(&rgb[y * w * 3..(y + 1) * w * 3]);
    }
    let mut ihdr = Vec::new();
    ihdr.extend((w as u32).to_be_bytes());
    ihdr.extend((h as u32).to_be_bytes());
    ihdr.extend([8, 2, 0, 0, 0]);
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    chunk(&mut png, b"IHDR", &ihdr);
    chunk(&mut png, b"IDAT", &crate::deflate::zlib(&rows));
    chunk(&mut png, b"IEND", &[]);
    png
}

pub fn write_png(path: &Path, w: usize, h: usize, rgb: &[u8]) -> std::io::Result<()> {
    fs::write(path, encode_png(w, h, rgb))
}
