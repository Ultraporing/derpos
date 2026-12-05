//! CP437 <-> Unicode for the characters a German keyboard and file names need.

const PAIRS: [(char, u8); 9] = [
    ('ä', 0x84), ('ö', 0x94), ('ü', 0x81), ('Ä', 0x8E), ('Ö', 0x99), ('Ü', 0x9A), ('ß', 0xE1),
    ('°', 0xF8), ('§', 0x15),
];

pub fn to_cp437(c: char) -> u8 {
    if c.is_ascii() {
        return c as u8;
    }
    PAIRS.iter().find(|p| p.0 == c).map_or(b'?', |p| p.1)
}

pub fn from_cp437(b: u8) -> char {
    if b.is_ascii() {
        return b as char;
    }
    PAIRS.iter().find(|p| p.1 == b).map_or('?', |p| p.0)
}
