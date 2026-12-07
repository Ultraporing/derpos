//! Unicode: the glyph table (GNU Unifont, see unifont-LICENSE.txt, built by
//! derptool mkunifont), column widths, UTF-8 input and line editing. Nothing
//! here needs the heap to look up or decode, so early boot and panics can print.

use alloc::string::String;

static FONT: &[u8] = include_bytes!("unifont.bin");
const PAGES_AT: usize = 8 + 256 * 2;
const NONE: u32 = u32::MAX;
const REPLACEMENT: char = '\u{FFFD}';
/// Characters a command line may hold.
const LINE_LIMIT: usize = 200;

fn le(at: usize, bytes: usize) -> u32 {
    let Some(b) = FONT.get(at..at + bytes) else { return NONE };
    b.iter().rev().fold(0, |v, &b| v << 8 | b as u32)
}

/// The table entry of a code point of the basic multilingual plane.
fn entry(c: u32) -> u32 {
    if c > 0xFFFF {
        return NONE;
    }
    let page = le(8 + (c >> 8) as usize * 2, 2);
    if page == 0xFFFF {
        return NONE;
    }
    le(PAGES_AT + (page as usize * 256 + (c & 0xFF) as usize) * 4, 4)
}

pub struct Glyph {
    rows: &'static [u8], // 16 rows of one or two bytes
    wide: bool,
    /// Zero for combining marks: how far left of the pen they are drawn.
    pub shift: usize,
    /// Columns the character advances: 0, 1 or 2.
    pub cells: usize,
}

impl Glyph {
    /// Width of the bitmap in pixels.
    pub fn width(&self) -> usize {
        if self.wide { 16 } else { 8 }
    }

    /// Is pixel (x, y) of the bitmap set?
    pub fn pixel(&self, x: usize, y: usize) -> bool {
        let at = y * (self.width() / 8) + x / 8;
        x < self.width() && self.rows.get(at).is_some_and(|b| b & (0x80 >> (x % 8)) != 0)
    }
}

/// Does the font have a glyph of its own for `c`?
pub fn has_glyph(c: char) -> bool {
    entry(c as u32) != NONE
}

/// The glyph of `c`; characters without one show U+FFFD.
pub fn glyph(c: char) -> Glyph {
    let code = c as u32;
    let mut e = entry(code);
    let mut cells = None;
    if e == NONE {
        // outside the font: keep the columns other software would give it
        cells = Some(match code {
            0xE0000..=0xE0FFF => 0,
            0x1F300..=0x1F64F | 0x1F900..=0x1F9FF | 0x20000..=0x3FFFF => 2,
            _ => 1,
        });
        e = entry(REPLACEMENT as u32);
    }
    let (wide, zero) = (e & 1 << 30 != 0, e & 1 << 31 != 0);
    let bitmaps = PAGES_AT + le(4, 4) as usize * 1024;
    let at = bitmaps + (e & 0xF_FFFF) as usize * 16;
    let rows = FONT.get(at..at + if wide { 32 } else { 16 }).unwrap_or(&[]);
    let rows = if cells == Some(0) { &[] } else { rows };
    let cells = cells.unwrap_or(if zero {
        0
    } else if wide {
        2
    } else {
        1
    });
    Glyph { rows, wide, shift: (e >> 20 & 0x1F) as usize, cells }
}

/// Columns `c` takes on the console and in the desktop.
pub fn cells(c: char) -> usize {
    glyph(c).cells
}

/// Columns a string takes.
pub fn columns(s: &str) -> usize {
    s.chars().map(cells).sum()
}

/// Keys that are not characters, as private use code points: never typed into a line.
pub const UP: char = '\u{E000}';
pub const DOWN: char = '\u{E001}';
pub const LEFT: char = '\u{E002}';
pub const RIGHT: char = '\u{E003}';
pub const DELETE: char = '\u{E004}';
pub const HOME: char = '\u{E005}';
pub const END: char = '\u{E006}';
/// The Win key or Ctrl+Esc: opens the desktop's start menu.
pub const MENU: char = '\u{E007}';
pub const INSERT: char = '\u{E008}';
pub const PAGE_UP: char = '\u{E009}';
pub const PAGE_DOWN: char = '\u{E00A}';

/// The function key F`n` (1 to 12).
pub fn function(n: usize) -> char {
    char::from_u32(0xE010 + n.clamp(1, 12) as u32 - 1).unwrap_or('\0')
}

/// Which function key `c` is, if it is one.
pub fn function_number(c: char) -> Option<usize> {
    (0xE010..0xE01C).contains(&(c as u32)).then(|| c as usize - 0xE010 + 1)
}

/// Appends a typed character to a command line. False if it is not accepted:
/// controls, a full line, or a combining mark with nothing to combine with.
pub fn type_char(line: &mut String, c: char) -> bool {
    let ok = !c.is_control()
        && !('\u{E000}'..='\u{F8FF}').contains(&c)
        && line.chars().count() < LINE_LIMIT
        && !(line.is_empty() && cells(c) == 0);
    if ok {
        line.push(c);
    }
    ok
}

/// Backspace: removes the last character together with its combining marks.
/// Returns the columns it took.
pub fn erase_char(line: &mut String) -> usize {
    while let Some(c) = line.pop() {
        let n = cells(c);
        if n > 0 {
            return n;
        }
    }
    0
}

/// Incremental UTF-8 decoder. Every invalid or truncated sequence becomes
/// U+FFFD; the byte that cuts a sequence short is not lost.
pub struct Utf8Decoder {
    code: u32,
    missing: u8,
    // allowed range of the next continuation byte (excludes overlong forms,
    // surrogates and values above U+10FFFF)
    low: u8,
    high: u8,
}

impl Utf8Decoder {
    pub const fn new() -> Utf8Decoder {
        Utf8Decoder { code: 0, missing: 0, low: 0x80, high: 0xBF }
    }

    /// Takes one byte, returns the (up to two) characters it completes.
    pub fn push(&mut self, byte: u8) -> [Option<char>; 2] {
        let mut broken = None;
        if self.missing > 0 {
            if (self.low..=self.high).contains(&byte) {
                self.code = self.code << 6 | (byte & 0x3F) as u32;
                self.missing -= 1;
                (self.low, self.high) = (0x80, 0xBF);
                let done = (self.missing == 0).then(|| char::from_u32(self.code).unwrap_or(REPLACEMENT));
                return [done, None];
            }
            self.missing = 0;
            broken = Some(REPLACEMENT);
        }
        (self.low, self.high) = (0x80, 0xBF);
        let first = match byte {
            0..=0x7F => return [broken, Some(byte as char)],
            0xC2..=0xDF => (1, byte & 0x1F),
            0xE0..=0xEF => (2, byte & 0x0F),
            0xF0..=0xF4 => (3, byte & 0x07),
            _ => return [broken, Some(REPLACEMENT)],
        };
        match byte {
            0xE0 => self.low = 0xA0,
            0xED => self.high = 0x9F,
            0xF0 => self.low = 0x90,
            0xF4 => self.high = 0x8F,
            _ => {}
        }
        (self.missing, self.code) = (first.0, first.1 as u32);
        [broken, None]
    }
}
