//! The VGA card as far as mode 13h (320x200, 256 colours, one byte per pixel at A000:0000) needs it: the DAC palette
//! on ports 3C6 to 3C9, the retrace bit of port 3DA (timed, 70 frames a second) and the picture itself. The
//! guest writes the video memory, which is plain guest RAM; the host copies it scaled to the screen about 60 times
//! a second. Needs the text mode console (it owns the frame buffer; a window of the desktop comes later).

use super::{Dos, Host};
use crate::{console, cpu};

const VRAM: usize = 0xA_0000;
const SIZE: usize = 320 * 200;
/// A frame of the card lasts 14.3 ms; the last part of it is the vertical retrace.
const FRAME_US: u64 = 14_286;
const RETRACE_US: u64 = 13_000;
const PRESENT_US: u64 = 16_000;

pub struct Vga {
    /// 3 text, 0x13 graphics.
    pub mode: u8,
    palette: [[u8; 3]; 256],
    write_index: u8,
    read_index: u8,
    write_phase: u8,
    read_phase: u8,
    mask: u8,
    last_shown: u64,
}

impl Vga {
    pub fn new() -> Vga {
        Vga {
            mode: 3,
            palette: default_palette(),
            write_index: 0,
            read_index: 0,
            write_phase: 0,
            read_phase: 0,
            mask: 0xFF,
            last_shown: 0,
        }
    }
}

/// The palette after a mode set: the 16 text colours, 16 greys, a 6x6x6 colour cube, black (6 bit values).
fn default_palette() -> [[u8; 3]; 256] {
    const TEXT: [[u8; 3]; 16] = [
        [0, 0, 0],
        [0, 0, 42],
        [0, 42, 0],
        [0, 42, 42],
        [42, 0, 0],
        [42, 0, 42],
        [42, 21, 0],
        [42, 42, 42],
        [21, 21, 21],
        [21, 21, 63],
        [21, 63, 21],
        [21, 63, 63],
        [63, 21, 21],
        [63, 21, 63],
        [63, 63, 21],
        [63, 63, 63],
    ];
    let mut palette = [[0u8; 3]; 256];
    palette[..16].copy_from_slice(&TEXT);
    for i in 0..16 {
        let grey = (i * 63 / 15) as u8;
        palette[16 + i] = [grey; 3];
    }
    for i in 0..216 {
        let level = |v: usize| (v * 63 / 5) as u8;
        palette[32 + i] = [level(i / 36), level(i / 6 % 6), level(i % 6)];
    }
    palette
}

fn microseconds() -> u64 {
    (cpu::rdtsc() as u128 * 1_000_000 / cpu::tsc_per_second().max(1) as u128) as u64
}

impl<H: Host> Dos<H> {
    /// A text mode program writes to the console; a graphics one draws into its video memory.
    pub(super) fn out(&mut self, bytes: &[u8]) {
        if self.vga.mode == 3 {
            self.host.write(bytes);
        }
    }

    /// Mode 13h. Only on the text console: the desktop owns the screen otherwise.
    pub(super) fn enter_graphics(&mut self) -> Result<(), &'static str> {
        if crate::gui::active() {
            return Err(
                "this program needs a graphics mode: run it in the text console (Ctrl+Alt+Q leaves the desktop)",
            );
        }
        let Some((fb, _, height, stride, _)) = console::framebuffer() else {
            return Err("there is no frame buffer for a graphics mode");
        };
        if let Some(ram) = self.guest(0xA000, 0, SIZE) {
            ram.fill(0);
        }
        self.vga.palette = default_palette();
        self.vga.mode = 0x13;
        for row in 0..height {
            unsafe { core::slice::from_raw_parts_mut(fb.add(row * stride), stride).fill(0) };
        }
        self.vga.last_shown = 0;
        Ok(())
    }

    pub(super) fn leave_graphics(&mut self) {
        if self.vga.mode != 3 {
            self.vga.mode = 3;
            console::repaint();
        }
    }

    /// Copies the picture to the screen if it is time (about 60 times a second).
    pub(super) fn present(&mut self) {
        if self.vga.mode != 0x13 {
            return;
        }
        let now = microseconds();
        if now.saturating_sub(self.vga.last_shown) < PRESENT_US {
            return;
        }
        self.vga.last_shown = now;
        let Some((fb, width, height, stride, bgr)) = console::framebuffer() else { return };
        let scale = (width / 320).min(height / 200).max(1);
        let (x0, y0) = (width.saturating_sub(320 * scale) / 2, height.saturating_sub(200 * scale) / 2);
        let palette = self.vga.palette;
        let mask = self.vga.mask;
        let Some(picture) = self.guest(0xA000, 0, SIZE).map(|p| p.to_vec()) else { return };
        let colour = |index: u8| {
            let [r, g, b] = palette[(index & mask) as usize];
            let wide = |v: u8| ((v as u32) << 2 | (v as u32) >> 4) & 0xFF;
            let (r, g, b) = (wide(r), wide(g), wide(b));
            if bgr { b | g << 8 | r << 16 } else { r | g << 8 | b << 16 }
        };
        let mut line = alloc::vec![0u32; 320 * scale];
        for (y, row) in picture.chunks(320).enumerate() {
            for (x, &index) in row.iter().enumerate() {
                line[x * scale..(x + 1) * scale].fill(colour(index));
            }
            for k in 0..scale {
                let target = (y0 + y * scale + k) * stride + x0;
                if y0 + y * scale + k < height && x0 + line.len() <= stride {
                    unsafe { core::ptr::copy_nonoverlapping(line.as_ptr(), fb.add(target), line.len()) };
                }
            }
        }
    }

    pub(super) fn vga_in(&mut self, port: u16) -> Option<u32> {
        Some(match port {
            0x3DA => {
                let retrace = microseconds() % FRAME_US >= RETRACE_US;
                if retrace { 9 } else { 0 }
            }
            0x3C6 => self.vga.mask as u32,
            0x3C7 => 3,
            0x3C8 => self.vga.write_index as u32,
            0x3C9 => {
                let value = self.vga.palette[self.vga.read_index as usize][self.vga.read_phase as usize] as u32;
                self.vga.read_phase += 1;
                if self.vga.read_phase == 3 {
                    self.vga.read_phase = 0;
                    self.vga.read_index = self.vga.read_index.wrapping_add(1);
                }
                value
            }
            _ => return None,
        })
    }

    pub(super) fn vga_out(&mut self, port: u16, value: u8) -> bool {
        match port {
            0x3C6 => self.vga.mask = value,
            0x3C7 => {
                self.vga.read_index = value;
                self.vga.read_phase = 0;
            }
            0x3C8 => {
                self.vga.write_index = value;
                self.vga.write_phase = 0;
            }
            0x3C9 => {
                self.vga.palette[self.vga.write_index as usize][self.vga.write_phase as usize] = value & 63;
                self.vga.write_phase += 1;
                if self.vga.write_phase == 3 {
                    self.vga.write_phase = 0;
                    self.vga.write_index = self.vga.write_index.wrapping_add(1);
                }
            }
            _ => return false,
        }
        true
    }

    /// INT 10h functions of the palette and the pixels in mode 13h.
    pub(super) fn vga_service(&mut self) -> bool {
        let (ax, bx, cx, dx) = (
            self.reg(crate::vm::Reg::Ax),
            self.reg(crate::vm::Reg::Bx),
            self.reg(crate::vm::Reg::Cx),
            self.reg(crate::vm::Reg::Dx),
        );
        match ax {
            0x1010 => {
                self.vga.palette[(bx & 0xFF) as usize] = [(dx >> 8) as u8 & 63, (cx >> 8) as u8 & 63, cx as u8 & 63]
            }
            0x1012 | 0x1017 => {
                let (first, count) = (bx as usize & 0xFF, (cx as usize).min(256));
                let (segment, offset) = (self.reg(crate::vm::Reg::Es), dx);
                let Some(table) = self.guest(segment, offset, count * 3).map(|t| t.to_vec()) else { return true };
                if ax == 0x1012 {
                    for i in 0..count {
                        self.vga.palette[(first + i) & 0xFF] =
                            [table[i * 3] & 63, table[i * 3 + 1] & 63, table[i * 3 + 2] & 63];
                    }
                } else {
                    let out: alloc::vec::Vec<u8> =
                        (0..count).flat_map(|i| self.vga.palette[(first + i) & 0xFF]).collect();
                    if let Some(target) = self.guest(segment, offset, out.len()) {
                        target.copy_from_slice(&out);
                    }
                }
            }
            0x1015 => {
                let [r, g, b] = self.vga.palette[(bx & 0xFF) as usize];
                self.put(crate::vm::Reg::Dx, (r as u16) << 8);
                self.put(crate::vm::Reg::Cx, (g as u16) << 8 | b as u16);
            }
            _ => return false,
        }
        true
    }
}
