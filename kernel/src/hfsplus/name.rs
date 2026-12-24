//! HFS+ names: UTF-16, stored decomposed, ordered by Apple's case folding (TN1150) on case-insensitive volumes.
//! A wrong order corrupts the catalog tree, so the folding is the whole table of the note.

use crate::block::Result;
use alloc::string::String;
use alloc::vec::Vec;
use core::cmp::Ordering;

/// (first, last, step, distance): the code units in the range that fold to `unit + distance`.
const SHIFTED: [(u16, u16, u16, u16); 24] = [
    (0x0041, 0x005A, 1, 0x20),
    (0x0391, 0x03A1, 1, 0x20),
    (0x03A3, 0x03A9, 1, 0x20),
    (0x03E2, 0x03EE, 2, 1),
    (0x0402, 0x0402, 1, 0x50),
    (0x0404, 0x0406, 1, 0x50),
    (0x0408, 0x040B, 1, 0x50),
    (0x040F, 0x040F, 1, 0x50),
    (0x0410, 0x0418, 1, 0x20),
    (0x041A, 0x042F, 1, 0x20),
    (0x0460, 0x0474, 2, 1),
    (0x0478, 0x0480, 2, 1),
    (0x0490, 0x04BE, 2, 1),
    (0x04C3, 0x04C3, 1, 1),
    (0x04C7, 0x04C7, 1, 1),
    (0x04CB, 0x04CB, 1, 1),
    (0x0531, 0x0556, 1, 0x30),
    (0x10A0, 0x10C5, 1, 0x30),
    (0x2160, 0x216F, 1, 0x10),
    (0xFF21, 0xFF3A, 1, 0x20),
    // the Latin letters without a decomposition
    (0x00C6, 0x00C6, 1, 0x20),
    (0x00D0, 0x00D0, 1, 0x20),
    (0x00D8, 0x00D8, 1, 0x20),
    (0x00DE, 0x00DE, 1, 0x20),
];

/// The Latin extended letters of the table: (from, to).
const LATIN: [(u16, u16); 51] = [
    (0x0110, 0x0111),
    (0x0126, 0x0127),
    (0x0132, 0x0133),
    (0x013F, 0x0140),
    (0x0141, 0x0142),
    (0x014A, 0x014B),
    (0x0152, 0x0153),
    (0x0166, 0x0167),
    (0x0181, 0x0253),
    (0x0182, 0x0183),
    (0x0184, 0x0185),
    (0x0186, 0x0254),
    (0x0187, 0x0188),
    (0x0189, 0x0256),
    (0x018A, 0x0257),
    (0x018B, 0x018C),
    (0x018E, 0x01DD),
    (0x018F, 0x0259),
    (0x0190, 0x025B),
    (0x0191, 0x0192),
    (0x0193, 0x0260),
    (0x0194, 0x0263),
    (0x0196, 0x0269),
    (0x0197, 0x0268),
    (0x0198, 0x0199),
    (0x019C, 0x026F),
    (0x019D, 0x0272),
    (0x019F, 0x0275),
    (0x01A2, 0x01A3),
    (0x01A4, 0x01A5),
    (0x01A7, 0x01A8),
    (0x01A9, 0x0283),
    (0x01AC, 0x01AD),
    (0x01AE, 0x0288),
    (0x01B1, 0x028A),
    (0x01B2, 0x028B),
    (0x01B3, 0x01B4),
    (0x01B5, 0x01B6),
    (0x01B7, 0x0292),
    (0x01B8, 0x01B9),
    (0x01BC, 0x01BD),
    (0x01C4, 0x01C6),
    (0x01C5, 0x01C6),
    (0x01C7, 0x01C9),
    (0x01C8, 0x01C9),
    (0x01CA, 0x01CC),
    (0x01CB, 0x01CC),
    (0x01E4, 0x01E5),
    (0x01F1, 0x01F3),
    (0x01F2, 0x01F3),
    (0x0000, 0xFFFF),
];

/// What a code unit counts as in the order; 0 means it is not counted at all.
pub fn fold(unit: u16) -> u16 {
    if matches!(unit, 0x200C..=0x200F | 0x202A..=0x202E | 0x206A..=0x206F | 0xFEFF) {
        return 0;
    }
    for (first, last, step, distance) in SHIFTED {
        if (first..=last).contains(&unit) && (unit - first) % step == 0 {
            return unit + distance;
        }
    }
    LATIN.iter().find(|&&(from, _)| from == unit).map_or(unit, |&(_, to)| to)
}

/// The order of two names in the catalog.
pub fn compare(case_fold: bool, a: &[u16], b: &[u16]) -> Ordering {
    if !case_fold {
        return a.cmp(b);
    }
    let folded = |s: &'_ [u16]| s.iter().map(|&u| fold(u)).filter(|&u| u != 0).collect::<Vec<_>>();
    folded(a).cmp(&folded(b))
}

/// The accented Latin-1 letters and their decomposition: (letter, base, combining mark). Lower case letters follow
/// from the upper case ones; U+00FF has no upper case partner in Latin-1.
const UPPER: [(u16, u8, u16); 26] = [
    (0xC0, b'A', 0x300),
    (0xC1, b'A', 0x301),
    (0xC2, b'A', 0x302),
    (0xC3, b'A', 0x303),
    (0xC4, b'A', 0x308),
    (0xC5, b'A', 0x30A),
    (0xC7, b'C', 0x327),
    (0xC8, b'E', 0x300),
    (0xC9, b'E', 0x301),
    (0xCA, b'E', 0x302),
    (0xCB, b'E', 0x308),
    (0xCC, b'I', 0x300),
    (0xCD, b'I', 0x301),
    (0xCE, b'I', 0x302),
    (0xCF, b'I', 0x308),
    (0xD1, b'N', 0x303),
    (0xD2, b'O', 0x300),
    (0xD3, b'O', 0x301),
    (0xD4, b'O', 0x302),
    (0xD5, b'O', 0x303),
    (0xD6, b'O', 0x308),
    (0xD9, b'U', 0x300),
    (0xDA, b'U', 0x301),
    (0xDB, b'U', 0x302),
    (0xDC, b'U', 0x308),
    (0xDD, b'Y', 0x301),
];

fn latin_pairs() -> impl Iterator<Item = (u16, u16, u16)> {
    UPPER
        .iter()
        .flat_map(|&(c, base, mark)| [(c, u16::from(base), mark), (c + 0x20, u16::from(base) + 0x20, mark)])
        .chain([(0xFF, u16::from(b'y'), 0x308)])
}

/// The stored form of a typed name (Latin-1 letters decomposed; everything else as typed).
pub fn decompose(name: &str) -> Vec<u16> {
    let mut out = Vec::with_capacity(name.len());
    for unit in name.encode_utf16() {
        let unit = if unit == u16::from(b':') { u16::from(b'/') } else { unit };
        match latin_pairs().find(|p| p.0 == unit) {
            Some((_, base, mark)) => out.extend([base, mark]),
            None => out.push(unit),
        }
    }
    out
}

/// The name to show for a stored one: composed again, and '/' (legal on the disk) as ':' as macOS and Linux show it.
pub fn show(units: &[u16]) -> String {
    let mut out: Vec<u16> = Vec::with_capacity(units.len());
    for &unit in units {
        let composed = out.last().and_then(|&base| latin_pairs().find(|p| p.1 == base && p.2 == unit));
        match composed {
            Some((letter, _, _)) => {
                out.pop();
                out.push(letter);
            }
            None => out.push(if unit == u16::from(b'/') { u16::from(b':') } else { unit }),
        }
    }
    char::decode_utf16(out).map(|c| c.unwrap_or('\u{FFFD}')).collect()
}

/// The units of a name DerpOS may create. Only characters whose stored form is known: anything with a decomposition
/// that is not handled here would not be found by macOS.
pub fn new_name(name: &str) -> Result<Vec<u16>> {
    let known = |c: char| {
        matches!(c, ' '..='~' | '\u{A1}'..='\u{FF}' | '\u{2010}'..='\u{2027}' | '\u{20AC}' | '\u{4E00}'..='\u{9FFF}')
            && c != ':'
            && c != '/'
    };
    if name.is_empty() || name == "." || name == ".." {
        return Err("not a file name");
    }
    if !name.chars().all(known) {
        return Err("HFS+: this name has characters DerpOS cannot create there (Latin, punctuation, CJK)");
    }
    let units = decompose(name);
    if units.len() > 255 {
        return Err("HFS+: the name is too long");
    }
    Ok(units)
}
