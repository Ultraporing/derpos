//! Converts GNU Unifont into the glyph table the kernel includes (port of tools/mkunifont.py).
//!
//!     derptool mkunifont <unifont-X.hex[.gz]> <unifont-combining-X.txt> <OFL-1.1.txt>
//!                        kernel/src/unifont.bin kernel/src/unifont-LICENSE.txt
//!
//! Get the first two from font/precompiled/ of the release tarball (https://ftp.gnu.org/gnu/unifont/,
//! check the .sig), the third from its top directory. The font is used under the SIL Open Font License
//! 1.1; the notice and licence are written to the licence file and appended to the table.
//! The checked-in table: Unifont 18.0.02, Unicode data 17.0.0 (the category ranges in unicat.rs).
//!
//! Table, little-endian (read by kernel/src/text.rs):
//!     "DUF1", u32 number of pages
//!     u16[256]      page of code points (n << 8), 0xFFFF: none
//!     u32[256] each page: one entry per code point, 0xFFFFFFFF: no glyph
//!                   bits 0-19  bitmap offset / 16
//!                   bits 20-24 combining marks: pixels left of the pen position
//!                   bit 30     16 pixels wide (two cells), else 8
//!                   bit 31     zero width
//!     bitmaps       16 rows of 1 or 2 bytes, leftmost pixel in the top bit
//!     notice and licence, UTF-8

use super::common::*;
use super::unicat;
use std::collections::{BTreeMap, HashMap};

const NOTICE: &str = "The glyph table of DerpOS (kernel/src/unifont.bin) is a converted form of GNU
Unifont (https://unifoundry.com/unifont/), used under the SIL Open Font License
version 1.1 (Unifont is also available under the GNU GPL 2+ with the font
embedding exception).

Copyright (C) 1998-2026 Roman Czyborra, Paul Hardy, Qianqian Fang, Andrew Miller,
Johnnie Weaver, David Corbett, Ælla Chiana Moskopp, Rebecca Bettencourt,
Minseo Lee, Ho-Seok Ee, et al.

";
// format characters that are visible and take a column
const VISIBLE_FORMAT: [u32; 12] = [0xAD, 0x600, 0x601, 0x602, 0x603, 0x604, 0x605, 0x6DD, 0x70F, 0x890, 0x891, 0x8E2];

fn in_ranges(table: &[(u16, u16)], code: u32) -> bool {
    table.iter().any(|&(a, b)| (a as u32..=b as u32).contains(&code))
}

// ---------------------------------------------------------------- gzip (std has none)

struct Bits<'a> {
    d: &'a [u8],
    pos: usize,
    bit: u32,
    cnt: u32,
}

impl Bits<'_> {
    fn get(&mut self, n: u32) -> R<u32> {
        while self.cnt < n {
            let b = *self.d.get(self.pos).ok_or("gzip: unexpected end of data")?;
            self.pos += 1;
            self.bit |= (b as u32) << self.cnt;
            self.cnt += 8;
        }
        let v = if n == 0 { 0 } else { self.bit & ((1u32 << n) - 1) };
        self.bit = if n >= 32 { 0 } else { self.bit >> n };
        self.cnt -= n;
        Ok(v)
    }
}

struct Huff {
    count: [u16; 16],
    symbol: Vec<u16>,
}

fn huff(lengths: &[u8]) -> Huff {
    let mut count = [0u16; 16];
    for &l in lengths {
        count[l as usize] += 1;
    }
    let mut offs = [0u16; 16];
    for i in 1..15 {
        offs[i + 1] = offs[i] + count[i];
    }
    let mut symbol = vec![0u16; lengths.len()];
    for (s, &l) in lengths.iter().enumerate() {
        if l != 0 {
            symbol[offs[l as usize] as usize] = s as u16;
            offs[l as usize] += 1;
        }
    }
    Huff { count, symbol }
}

fn decode(b: &mut Bits, h: &Huff) -> R<usize> {
    let (mut code, mut first, mut index) = (0i32, 0i32, 0i32);
    for len in 1..16 {
        code |= b.get(1)? as i32;
        let count = h.count[len] as i32;
        if code - count < first {
            return Ok(h.symbol[(index + (code - first)) as usize] as usize);
        }
        index += count;
        first += count;
        first <<= 1;
        code <<= 1;
    }
    Err("gzip: bad Huffman code".into())
}

const LBASE: [u16; 29] =
    [3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258];
const LEXT: [u8; 29] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
const DBASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145,
    8193, 12289, 16385, 24577,
];
const DEXT: [u8; 30] =
    [0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13];

fn inflate(data: &[u8]) -> R<Vec<u8>> {
    let mut b = Bits { d: data, pos: 0, bit: 0, cnt: 0 };
    let mut out: Vec<u8> = Vec::new();
    loop {
        let last = b.get(1)?;
        match b.get(2)? {
            0 => {
                b.bit = 0;
                b.cnt = 0;
                let p = b.pos;
                if p + 4 > data.len() {
                    return Err("gzip: truncated".into());
                }
                let len = u16::from_le_bytes([data[p], data[p + 1]]) as usize;
                if p + 4 + len > data.len() {
                    return Err("gzip: truncated".into());
                }
                out.extend_from_slice(&data[p + 4..p + 4 + len]);
                b.pos = p + 4 + len;
            }
            t @ (1 | 2) => {
                let (lit, dist) = if t == 1 {
                    let mut l = [8u8; 288];
                    l[144..256].fill(9);
                    l[256..280].fill(7);
                    (huff(&l), huff(&[5u8; 30]))
                } else {
                    let (nlen, ndist, ncode) =
                        (b.get(5)? as usize + 257, b.get(5)? as usize + 1, b.get(4)? as usize + 4);
                    const ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];
                    let mut cl = [0u8; 19];
                    for &o in ORDER.iter().take(ncode) {
                        cl[o] = b.get(3)? as u8;
                    }
                    let ch = huff(&cl);
                    let mut lengths = vec![0u8; nlen + ndist];
                    let mut i = 0;
                    while i < nlen + ndist {
                        let sym = decode(&mut b, &ch)?;
                        if sym < 16 {
                            lengths[i] = sym as u8;
                            i += 1;
                        } else {
                            let (prev, rep) = match sym {
                                16 => {
                                    if i == 0 {
                                        return Err("gzip: bad repeat".into());
                                    }
                                    (lengths[i - 1], 3 + b.get(2)? as usize)
                                }
                                17 => (0, 3 + b.get(3)? as usize),
                                _ => (0, 11 + b.get(7)? as usize),
                            };
                            if i + rep > nlen + ndist {
                                return Err("gzip: bad repeat".into());
                            }
                            lengths[i..i + rep].fill(prev);
                            i += rep;
                        }
                    }
                    (huff(&lengths[..nlen]), huff(&lengths[nlen..]))
                };
                loop {
                    let sym = decode(&mut b, &lit)?;
                    if sym < 256 {
                        out.push(sym as u8);
                    } else if sym == 256 {
                        break;
                    } else {
                        let s = sym - 257;
                        if s >= 29 {
                            return Err("gzip: bad length symbol".into());
                        }
                        let len = LBASE[s] as usize + b.get(LEXT[s] as u32)? as usize;
                        let ds = decode(&mut b, &dist)?;
                        if ds >= 30 {
                            return Err("gzip: bad distance symbol".into());
                        }
                        let d = DBASE[ds] as usize + b.get(DEXT[ds] as u32)? as usize;
                        if d > out.len() {
                            return Err("gzip: distance too far back".into());
                        }
                        for _ in 0..len {
                            out.push(out[out.len() - d]);
                        }
                    }
                }
            }
            _ => return Err("gzip: bad block type".into()),
        }
        if last == 1 {
            return Ok(out);
        }
    }
}

fn gunzip(d: &[u8]) -> R<Vec<u8>> {
    if d.len() < 18 || d[0] != 0x1F || d[1] != 0x8B || d[2] != 8 {
        return Err("not a gzip file".into());
    }
    let flg = d[3];
    let mut p = 10;
    if flg & 4 != 0 {
        p += 2 + u16::from_le_bytes([d[p], d[p + 1]]) as usize;
    }
    for bit in [8u8, 16] {
        if flg & bit != 0 {
            while *d.get(p).ok_or("gzip: truncated header")? != 0 {
                p += 1;
            }
            p += 1;
        }
    }
    if flg & 2 != 0 {
        p += 2;
    }
    if p >= d.len() {
        return Err("gzip: truncated header".into());
    }
    inflate(&d[p..])
}

/// Python's text-mode read: UTF-8, universal newlines.
fn read(path: &str) -> R<String> {
    let mut raw = read_file(path)?;
    if path.ends_with(".gz") {
        raw = gunzip(&raw)?;
    }
    let s = String::from_utf8(raw).map_err(|e| format!("{path}: {e}"))?;
    Ok(s.replace("\r\n", "\n").replace('\r', "\n"))
}

pub fn run(a: &[String]) -> R<i32> {
    if a.len() != 5 {
        return Err("usage: derptool mkunifont <unifont-X.hex[.gz]> <unifont-combining-X.txt> <OFL-1.1.txt> kernel/src/unifont.bin kernel/src/unifont-LICENSE.txt".into());
    }
    let mut glyphs: BTreeMap<u32, Vec<u8>> = BTreeMap::new();
    for line in read(&a[0])?.split_whitespace() {
        let (code, bits) = line.split_once(':').ok_or_else(|| format!("bad line {line:?}"))?;
        let c = u32::from_str_radix(code, 16).map_err(|_| format!("bad code point {code}"))?;
        if c <= 0xFFFF {
            if bits.len() != 32 && bits.len() != 64 {
                return Err(format!("unexpected glyph size at {code}"));
            }
            let bytes: R<Vec<u8>> = (0..bits.len() / 2)
                .map(|i| u8::from_str_radix(&bits[i * 2..i * 2 + 2], 16).map_err(|_| format!("bad hex at {code}")))
                .collect();
            glyphs.insert(c, bytes?);
        }
    }
    let mut offsets: HashMap<u32, i64> = HashMap::new();
    for line in read(&a[1])?.split_whitespace() {
        let (k, v) = line.split_once(':').ok_or_else(|| format!("bad line {line:?}"))?;
        offsets.insert(
            u32::from_str_radix(k, 16).map_err(|_| format!("bad code point {k}"))?,
            v.parse().map_err(|_| format!("bad offset {v}"))?,
        );
    }

    let mut bitmaps: Vec<u8> = Vec::new();
    let mut seen: HashMap<Vec<u8>, u32> = HashMap::new();
    let mut entries: BTreeMap<u32, u32> = BTreeMap::new();
    for (&code, bitmap) in &glyphs {
        let cf = in_ranges(&unicat::CF, code);
        let invisible = (cf && !VISIBLE_FORMAT.contains(&code)) || code == 0x200B;
        let mark = in_ranges(&unicat::MARK, code) || (in_ranges(&unicat::CN, code) && offsets.contains_key(&code));
        let zero = invisible || mark || (0x1160..=0x11FF).contains(&code);
        let bitmap = if invisible { vec![0u8; bitmap.len()] } else { bitmap.clone() }; // Unifont draws a labelled box
        let wide = bitmap.len() == 32;
        let mut shift: i64 = 0;
        if zero {
            shift = (-offsets.get(&code).copied().unwrap_or(0)).min(16);
            if shift == 0 {
                shift = if wide { 16 } else { 8 };
            }
            if shift < 0 {
                return Err(format!("negative shift at {code:04X}"));
            }
        }
        let idx = match seen.get(&bitmap) {
            Some(&i) => i,
            None => {
                let i = (bitmaps.len() / 16) as u32;
                bitmaps.extend_from_slice(&bitmap);
                seen.insert(bitmap, i);
                i
            }
        };
        entries.insert(code, idx | (shift as u32) << 20 | (wide as u32) << 30 | (zero as u32) << 31);
    }

    let mut pages: Vec<u32> = entries.keys().map(|c| c >> 8).collect();
    pages.dedup();
    let mut out: Vec<u8> = b"DUF1".to_vec();
    out.extend((pages.len() as u32).to_le_bytes());
    for n in 0..256u32 {
        let v = pages.iter().position(|&p| p == n).map_or(0xFFFF, |i| i as u16);
        out.extend(v.to_le_bytes());
    }
    for &page in &pages {
        for n in 0..256u32 {
            out.extend(entries.get(&(page << 8 | n)).copied().unwrap_or(0xFFFF_FFFF).to_le_bytes());
        }
    }
    out.extend(&bitmaps);
    let notice = format!("{NOTICE}{}", read(&a[2])?);
    let notice = notice.split('\n').map(|l| l.trim_end()).collect::<Vec<_>>().join("\n");
    out.extend(notice.as_bytes());
    io(std::fs::write(&a[3], &out)).map_err(|e| format!("{}: {e}", a[3]))?;
    io(std::fs::write(&a[4], notice.as_bytes())).map_err(|e| format!("{}: {e}", a[4]))?;
    println!("{} glyphs, {} pages, {} bytes", entries.len(), pages.len(), out.len());
    Ok(0)
}
