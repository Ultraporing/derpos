//! The VGA text mode (80x25, B800:0000): programs write characters and attributes straight into that memory
//! (Turbo C's conio does), or through INT 10h and INT 21h. Output through the BIOS or DOS goes to the console of
//! the host as long as the program leaves the memory alone; the first direct write switches to a screen of
//! its own (a window of the desktop, or the whole text console screen) that shows the memory, and the BIOS and DOS
//! output then goes into the memory too. At the end the screen is written to the console as plain text.

use super::{Dos, Host};
use crate::cpu;
use alloc::string::String;
use alloc::vec::Vec;

const BASE: usize = 0xB_8000;
const CELLS: usize = 80 * 25;
const BYTES: usize = CELLS * 2;
const WIDTH: usize = 640;
const HEIGHT: usize = 400;
const FRAME_US: u64 = 16_000;

#[derive(Default)]
pub struct Text {
    shadow: Vec<u8>,
    /// The screen of its own is on.
    pub screen: bool,
    cursor_drawn: (u8, u8),
    blink_phase: bool,
    last: u64,
}

/// The characters of code page 437 as Unicode.
const CP437: [char; 256] = {
    let high: [char; 128] = [
        'Ç', 'ü', 'é', 'â', 'ä', 'à', 'å', 'ç', 'ê', 'ë', 'è', 'ï', 'î', 'ì', 'Ä', 'Å', 'É', 'æ', 'Æ', 'ô', 'ö', 'ò',
        'û', 'ù', 'ÿ', 'Ö', 'Ü', '¢', '£', '¥', '₧', 'ƒ', 'á', 'í', 'ó', 'ú', 'ñ', 'Ñ', 'ª', 'º', '¿', '⌐', '¬', '½',
        '¼', '¡', '«', '»', '░', '▒', '▓', '│', '┤', '╡', '╢', '╖', '╕', '╣', '║', '╗', '╝', '╜', '╛', '┐', '└', '┴',
        '┬', '├', '─', '┼', '╞', '╟', '╚', '╔', '╩', '╦', '╠', '═', '╬', '╧', '╨', '╤', '╥', '╙', '╘', '╒', '╓', '╫',
        '╪', '┘', '┌', '█', '▄', '▌', '▐', '▀', 'α', 'ß', 'Γ', 'π', 'Σ', 'σ', 'µ', 'τ', 'Φ', 'Θ', 'Ω', 'δ', '∞', 'φ',
        'ε', '∩', '≡', '±', '≥', '≤', '⌠', '⌡', '÷', '≈', '°', '∙', '·', '√', 'ⁿ', '²', '■', '\u{A0}',
    ];
    let low: [char; 32] = [
        ' ', '☺', '☻', '♥', '♦', '♣', '♠', '•', '◘', '○', '◙', '♂', '♀', '♪', '♫', '☼', '►', '◄', '↕', '‼', '¶', '§',
        '▬', '↨', '↑', '↓', '→', '←', '∟', '↔', '▲', '▼',
    ];
    let mut table = [' '; 256];
    let mut i = 0;
    while i < 256 {
        table[i] = if i < 32 {
            low[i]
        } else if i < 127 {
            i as u8 as char
        } else if i == 127 {
            '⌂'
        } else {
            high[i - 128]
        };
        i += 1;
    }
    table
};

const COLOURS: [u32; 16] = [
    0x000000, 0x0000AA, 0x00AA00, 0x00AAAA, 0xAA0000, 0xAA00AA, 0xAA5500, 0xAAAAAA, 0x555555, 0x5555FF, 0x55FF55,
    0x55FFFF, 0xFF5555, 0xFF55FF, 0xFFFF55, 0xFFFFFF,
];

fn microseconds() -> u64 {
    (cpu::rdtsc() as u128 * 1_000_000 / cpu::tsc_per_second().max(1) as u128) as u64
}

impl<H: Host> Dos<H> {
    /// The screen as a BIOS leaves it: blanks in light grey.
    pub(super) fn init_text(&mut self) {
        self.blank_screen(0x07);
        self.text.shadow = self.machine.memory.ram()[BASE..BASE + BYTES].to_vec();
    }

    fn blank_screen(&mut self, attribute: u8) {
        let ram = self.machine.memory.ram();
        for cell in ram[BASE..BASE + BYTES].chunks_exact_mut(2) {
            cell.copy_from_slice(&[b' ', attribute]);
        }
        self.cursor = (0, 0);
    }

    /// A graphics mode takes the screen: the text screen of its own, if one is on, goes first.
    pub(super) fn close_text_screen(&mut self) {
        if core::mem::take(&mut self.text.screen) {
            self.host.graphics(false, 0, 0).ok();
        }
    }

    /// INT 10h function 00h in a text mode: the screen is cleared.
    pub(super) fn text_mode_set(&mut self) {
        self.blank_screen(0x07);
        if !self.text.screen {
            // nobody has seen the memory yet: the blank screen is the starting point again
            self.text.shadow = self.machine.memory.ram()[BASE..BASE + BYTES].to_vec();
        }
    }

    /// One character of BIOS or DOS output into the memory (the screen of its own is on).
    pub(super) fn text_put(&mut self, byte: u8) {
        let (mut row, mut column) = (self.cursor.0 as usize, self.cursor.1 as usize);
        match byte {
            b'\r' => column = 0,
            b'\n' => row += 1,
            8 => column = column.saturating_sub(1),
            7 | 0 => {}
            b'\t' => column = (column + 8) & !7,
            _ => {
                let at = BASE + (row.min(24) * 80 + column.min(79)) * 2;
                let ram = self.machine.memory.ram();
                let attribute = if ram[at + 1] == 0 { 0x07 } else { ram[at + 1] };
                ram[at] = byte;
                ram[at + 1] = attribute;
                column += 1;
            }
        }
        if column >= 80 {
            column = 0;
            row += 1;
        }
        while row >= 25 {
            self.text_scroll(0, 0, 24, 79, 1, 0x07, true);
            row -= 1;
        }
        self.cursor = (row as u8, column as u8);
    }

    /// Scrolls a window up or down by `lines` (0 clears it), filling with blanks of `attribute`.
    pub(super) fn text_scroll(
        &mut self,
        top: usize,
        left: usize,
        bottom: usize,
        right: usize,
        lines: usize,
        attribute: u8,
        up: bool,
    ) {
        let (bottom, right) = (bottom.min(24), right.min(79));
        if top > bottom || left > right {
            return;
        }
        let height = bottom - top + 1;
        let lines = if lines == 0 { height } else { lines.min(height) };
        let ram = self.machine.memory.ram();
        let cell = |row: usize, column: usize| BASE + (row * 80 + column) * 2;
        for step in 0..height {
            // up: rows move towards the top, so go from the top; down: from the bottom
            let row = if up { top + step } else { bottom - step };
            let from = if up { row + lines } else { row.wrapping_sub(lines) };
            for column in left..=right {
                let (a, source) = (cell(row, column), from);
                if source >= top && source <= bottom && lines < height {
                    let value = [ram[cell(source, column)], ram[cell(source, column) + 1]];
                    ram[a..a + 2].copy_from_slice(&value);
                } else {
                    ram[a..a + 2].copy_from_slice(&[b' ', attribute]);
                }
            }
        }
    }

    /// Write a character with an attribute (09h) or without (0Ah) `count` times from the cursor, which stays.
    pub(super) fn text_write(&mut self, byte: u8, attribute: Option<u8>, count: usize) {
        let start = self.cursor.0 as usize * 80 + self.cursor.1 as usize;
        let ram = self.machine.memory.ram();
        for i in 0..count.min(CELLS.saturating_sub(start)) {
            let at = BASE + (start + i) * 2;
            ram[at] = byte;
            if let Some(a) = attribute {
                ram[at + 1] = a;
            }
        }
    }

    pub(super) fn text_read(&mut self) -> u16 {
        let at = BASE + (self.cursor.0.min(24) as usize * 80 + self.cursor.1.min(79) as usize) * 2;
        let ram = self.machine.memory.ram();
        (ram[at + 1] as u16) << 8 | ram[at] as u16
    }

    /// Shows the memory if a program writes it, at most every 16 ms.
    pub(super) fn present_text(&mut self) {
        let now = microseconds();
        if now.saturating_sub(self.text.last) < FRAME_US {
            return;
        }
        let changed = self.machine.memory.ram()[BASE..BASE + BYTES] != self.text.shadow[..];
        if !self.text.screen {
            if !changed {
                return;
            }
            if self.host.graphics(true, WIDTH, HEIGHT).is_err() {
                return; // nowhere to show it: the program goes on, unseen
            }
            self.text.screen = true;
        }
        let blink = now / 400_000 % 2 == 0;
        if !changed && blink == self.text.blink_phase && self.cursor == self.text.cursor_drawn {
            return;
        }
        self.text.last = now;
        self.text.blink_phase = blink;
        self.text.cursor_drawn = self.cursor;
        self.text.shadow = self.machine.memory.ram()[BASE..BASE + BYTES].to_vec();
        let picture = self.render_text(blink);
        self.host.show(WIDTH, HEIGHT, &picture);
    }

    fn render_text(&self, blink: bool) -> Vec<u32> {
        let mut picture = alloc::vec![0u32; WIDTH * HEIGHT];
        for (index, cell) in self.text.shadow.chunks_exact(2).enumerate() {
            let (character, attribute) = (cell[0], cell[1]);
            let (row, column) = (index / 80, index % 80);
            let foreground = COLOURS[(attribute & 15) as usize];
            let mut background = COLOURS[(attribute >> 4 & 7) as usize];
            // the top bit of the attribute: blinking
            let hidden = attribute & 0x80 != 0 && !blink;
            let glyph = crate::text::glyph(CP437[character as usize]);
            for y in 0..16 {
                let line = (row * 16 + y) * WIDTH + column * 8;
                for x in 0..8 {
                    let on = !hidden && glyph.pixel(x, y);
                    picture[line + x] = if on { foreground } else { background };
                }
            }
            if (row as u8, column as u8) == self.cursor && blink {
                background = foreground;
                for y in 14..16 {
                    let line = (row * 16 + y) * WIDTH + column * 8;
                    picture[line..line + 8].fill(background);
                }
            }
        }
        picture
    }

    /// At the end of the program: the screen becomes text on the host's console.
    pub(super) fn text_end(&mut self) {
        if !self.text.screen {
            return;
        }
        self.text.screen = false;
        self.host.graphics(false, 0, 0).ok();
        let memory = self.machine.memory.ram()[BASE..BASE + BYTES].to_vec();
        let mut lines: Vec<String> = memory
            .chunks_exact(160)
            .map(|row| row.chunks_exact(2).map(|c| CP437[c[0] as usize]).collect::<String>().trim_end().into())
            .collect();
        while lines.last().is_some_and(|l| l.is_empty()) {
            lines.pop();
        }
        for line in lines {
            self.host.print(&line);
            self.host.print("\n");
        }
    }
}
