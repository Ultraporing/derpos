//! The CGA graphics modes: 4 and 5 (320x200, 4 colours) and 6 (640x200, 2 colours) at B800:0000. The picture is two
//! banks of 80 bytes a line, the even lines at 0 and the odd ones at 2000h; the memory is plain guest RAM. Colours
//! come from the colour select register (port 3D9h, INT 10h 0Bh).

use super::{Dos, Host};

const BASE: usize = 0xB_8000;
const SIZE: usize = 0x4000;
const ODD: usize = 0x2000;
const ROWS: usize = 200;
const ROW_BYTES: usize = 80;

/// The 16 colours of the card, 0xRRGGBB.
const COLOURS: [u32; 16] = [
    0x000000, 0x0000AA, 0x00AA00, 0x00AAAA, 0xAA0000, 0xAA00AA, 0xAA5500, 0xAAAAAA, 0x555555, 0x5555FF, 0x55FF55,
    0x55FFFF, 0xFF5555, 0xFF55FF, 0xFFFF55, 0xFFFFFF,
];

pub(super) fn is_cga(mode: u8) -> bool {
    matches!(mode, 4..=6)
}

/// (width, shown height) of a mode's picture: mode 6 has every line twice.
fn size(mode: u8) -> (usize, usize) {
    if mode == 6 { (640, 400) } else { (320, ROWS) }
}

/// The four colours of modes 4 and 5: the background, then the palette the register (or mode 5) selects.
fn palette(mode: u8, register: u8) -> [u32; 4] {
    let bright = if register & 0x10 != 0 { 8 } else { 0 };
    let three = match (mode, register & 0x20 != 0) {
        (5, _) => [3, 4, 7],
        (_, true) => [3, 5, 7],
        (_, false) => [2, 4, 6],
    };
    let pick = |i: usize| COLOURS[three[i] + bright];
    [COLOURS[(register & 15) as usize], pick(0), pick(1), pick(2)]
}

/// Byte and bit position (shift) of a pixel inside the video memory.
fn place(mode: u8, x: usize, y: usize) -> (usize, usize) {
    let line = (y & 1) * ODD + y / 2 * ROW_BYTES;
    if mode == 6 { (line + x / 8, 7 - x % 8) } else { (line + x / 4, 6 - 2 * (x % 4)) }
}

impl<H: Host> Dos<H> {
    pub(super) fn enter_cga(&mut self, mode: u8) -> Result<(), &'static str> {
        let (width, height) = size(mode);
        if self.vga.mode == 3 || size(self.vga.mode) != (width, height) || !is_cga(self.vga.mode) {
            self.leave_graphics();
            self.close_text_screen();
            self.host.graphics(true, width, height)?;
        }
        if let Some(ram) = self.linear(BASE, SIZE) {
            ram.fill(0);
        }
        self.vga.mode = mode;
        self.vga.cga = if mode == 6 { 0x3F } else { 0x30 };
        self.vga.last_shown = 0;
        Ok(())
    }

    /// The picture of the current CGA mode: (width, height, 0xRRGGBB).
    pub(super) fn cga_picture(&mut self) -> Option<(usize, usize, alloc::vec::Vec<u32>)> {
        let (mode, register) = (self.vga.mode, self.vga.cga);
        let (width, height) = size(mode);
        let memory = self.linear(BASE, SIZE)?;
        let four = palette(mode, register);
        let mut picture = alloc::vec![0u32; width * height];
        for (y, row) in picture.chunks_exact_mut(width).enumerate() {
            let line = if mode == 6 { y / 2 } else { y };
            for (x, pixel) in row.iter_mut().enumerate() {
                let (at, shift) = place(mode, x, line);
                *pixel = if mode == 6 {
                    if memory[at] >> shift & 1 != 0 { COLOURS[(register & 15) as usize] } else { 0 }
                } else {
                    four[(memory[at] >> shift & 3) as usize]
                };
            }
        }
        Some((width, height, picture))
    }

    /// INT 10h 0Ch (bit 7 of the colour: XOR) and 0Dh; `colour` is None to read.
    pub(super) fn cga_pixel(&mut self, x: usize, y: usize, colour: Option<u8>) -> u8 {
        let mode = self.vga.mode;
        let width = if mode == 6 { 640 } else { 320 };
        if x >= width || y >= ROWS {
            return 0;
        }
        let (at, shift) = place(mode, x, y);
        let mask = if mode == 6 { 1 } else { 3 };
        let Some(byte) = self.linear(BASE + at, 1) else { return 0 };
        if let Some(colour) = colour {
            let new = (colour & mask) << shift;
            if colour & 0x80 != 0 {
                byte[0] ^= new;
            } else {
                byte[0] = byte[0] & !(mask << shift) | new;
            }
        }
        byte[0] >> shift & mask
    }

    /// INT 10h 0Bh: BH=0 sets background and intensity, BH=1 the palette of the four colour modes.
    pub(super) fn cga_colours(&mut self, bx: u16) {
        let value = bx as u8;
        match bx >> 8 {
            0 => self.vga.cga = self.vga.cga & 0xE0 | value & 0x1F,
            1 => self.vga.cga = self.vga.cga & !0x20 | (value & 1) << 5,
            _ => {}
        }
        self.vga.last_shown = 0;
    }
}
