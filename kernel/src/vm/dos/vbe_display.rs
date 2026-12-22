//! VESA display control: the scan line length (4F06) and display start (4F07) for panning and page flipping, the
//! palette (4F09) and the protected mode interface (4F0A), and the picture they give.
//!
//! The protected mode interface is 32 bit code that the program copies and calls: it only passes its registers on to
//! INT 10h, so it needs no rights of its own.

use super::vbe::Active;
use super::{BIOS, Dos, Host, VIDEO, VIDEO_BYTES};
use crate::vm::Reg;
use alloc::vec::Vec;

/// Where the table of 4F0A is in the BIOS segment.
const INTERFACE: u16 = 0xB80;
/// BH of the INT 10h 4F07 the protected mode interface makes: the start is a dword address (CX low, DX high).
const BY_ADDRESS: u8 = 0xFF;
/// The longest scan line (twice the widest mode and some more).
const MAX_PITCH: usize = 8192;

/// The table: offsets of set window, set display start and set palette, no port list; then the three procedures
/// (`mov ax, 4F05h`; `int 10h`; `ret`, with `mov bh, 0FFh` for the display start).
#[rustfmt::skip]
const TABLE: [u8; 31] = [
    8, 0, 15, 0, 24, 0, 0, 0,
    0x66, 0xB8, 0x05, 0x4F, 0xCD, 0x10, 0xC3,
    0x66, 0xB8, 0x07, 0x4F, 0xB7, BY_ADDRESS, 0xCD, 0x10, 0xC3,
    0x66, 0xB8, 0x09, 0x4F, 0xCD, 0x10, 0xC3,
];

impl Active {
    /// Can a picture with this scan line length start at byte `start` of the video memory?
    fn shows(&self, pitch: usize, start: usize) -> bool {
        let row = self.mode.width as usize * self.mode.bytes as usize;
        let end = (self.mode.height as usize - 1) * pitch + row;
        pitch >= row && pitch <= MAX_PITCH && start.checked_add(end).is_some_and(|e| e <= VIDEO_BYTES)
    }
}

impl<H: Host> Dos<H> {
    /// 4F06: BL = 0 sets the length in pixels (CX), 1 asks, 2 sets it in bytes (CX), 3 asks for the longest. Answers
    /// BX = bytes, CX = pixels of a scan line and DX = how many lines fit into the video memory.
    pub(super) fn vbe_scan_line(&mut self, bx: u16) -> bool {
        let wanted = self.reg(Reg::Cx) as usize;
        let Some(active) = self.vga.vbe.as_mut() else { return false };
        let (bytes, height) = (active.mode.bytes as usize, active.mode.height as usize);
        let pitch = match bx as u8 {
            0 => wanted * bytes,
            1 => active.pitch,
            2 => wanted.next_multiple_of(bytes),
            3 => (VIDEO_BYTES / height).min(MAX_PITCH) & !(bytes - 1),
            _ => return false,
        };
        if matches!(bx as u8, 0 | 2) {
            if !active.shows(pitch, 0) {
                return false;
            }
            active.pitch = pitch;
            active.start = 0;
        }
        self.put(Reg::Bx, pitch as u16);
        self.put(Reg::Cx, (pitch / bytes) as u16);
        self.put(Reg::Dx, (VIDEO_BYTES / pitch).min(0xFFFF) as u16);
        true
    }

    /// 4F07: BL = 0 or 80h sets the first pixel (CX) and scan line (DX) of the picture, 1 asks for them.
    pub(super) fn vbe_display_start(&mut self, bx: u16) -> bool {
        let (x, y) = (self.reg(Reg::Cx) as usize, self.reg(Reg::Dx) as usize);
        let Some(active) = self.vga.vbe.as_mut() else { return false };
        match bx as u8 {
            0x00 | 0x80 => {
                let start = if (bx >> 8) as u8 == BY_ADDRESS {
                    (y << 16 | x) * 4
                } else {
                    y * active.pitch + x * active.mode.bytes as usize
                };
                if !active.shows(active.pitch, start) {
                    return false;
                }
                active.start = start;
                true
            }
            0x01 => {
                let (pitch, start, bytes) = (active.pitch, active.start, active.mode.bytes as usize);
                self.put(Reg::Bx, bx & 0x00FF);
                self.put(Reg::Cx, (start % pitch / bytes) as u16);
                self.put(Reg::Dx, (start / pitch) as u16);
                true
            }
            _ => false,
        }
    }

    /// 4F09: BL = 0 or 80h sets, 1 reads CX palette entries from DX at ES:(E)DI, each blue, green, red (6 bit) and
    /// a spare byte.
    pub(super) fn vbe_palette(&mut self, bx: u16) -> bool {
        let (count, first) = (self.reg(Reg::Cx) as usize, self.reg(Reg::Dx) as usize);
        if self.vga.vbe.is_none() || count > 256 || first >= 256 || first + count > 256 {
            return false;
        }
        let es = self.reg(Reg::Es);
        let di = if self.dpmi.bit32 && self.in_protected() { self.machine.edi() } else { self.reg(Reg::Di) as u32 };
        match bx as u8 {
            0x00 | 0x80 => {
                let Some(data) = self.client(es, di, count * 4).map(|d| d.to_vec()) else { return false };
                for (i, c) in data.chunks_exact(4).enumerate() {
                    self.vga.palette[first + i] = [c[2] & 63, c[1] & 63, c[0] & 63];
                }
                true
            }
            0x01 => {
                let data: Vec<u8> =
                    self.vga.palette[first..first + count].iter().flat_map(|&[r, g, b]| [b, g, r, 0]).collect();
                match self.client(es, di, data.len()) {
                    Some(target) => {
                        target.copy_from_slice(&data);
                        true
                    }
                    None => false,
                }
            }
            _ => false,
        }
    }

    /// 4F0A: ES:DI and CX are the table of the protected mode interface and its length.
    pub(super) fn vbe_protected_interface(&mut self, bx: u16) -> bool {
        if bx as u8 != 0 {
            return false;
        }
        let at = ((BIOS as usize) << 4) + INTERFACE as usize;
        self.machine.memory.ram()[at..at + TABLE.len()].copy_from_slice(&TABLE);
        // a DPMI program gets the real mode pointer: it reaches it through a selector of INT 31h 0002
        self.put(Reg::Es, BIOS);
        self.put(Reg::Di, INTERFACE);
        self.put(Reg::Cx, TABLE.len() as u16);
        true
    }

    /// The picture as 0xRRGGBB, with its size.
    pub(super) fn vbe_picture(&mut self) -> Option<(usize, usize, Vec<u32>)> {
        self.window_return();
        let active = self.vga.vbe.as_ref()?;
        let (mode, pitch, start) = (active.mode, active.pitch, active.start);
        let table = self.vga.colours();
        let (width, height) = (mode.width as usize, mode.height as usize);
        let row = width * mode.bytes as usize;
        let ram = self.machine.memory.ram();
        let video = ram.get(VIDEO..VIDEO + VIDEO_BYTES)?;
        let mut rgb = Vec::with_capacity(width * height);
        for y in 0..height {
            let data = video.get(start + y * pitch..start + y * pitch + row)?;
            if mode.bytes == 1 {
                rgb.extend(data.iter().map(|&p| table[p as usize]));
            } else {
                rgb.extend(data.chunks_exact(2).map(|p| wide(u16::from_le_bytes([p[0], p[1]]))));
            }
        }
        Some((width, height, rgb))
    }
}

/// A 5:6:5 pixel as 0xRRGGBB.
fn wide(pixel: u16) -> u32 {
    let (r, g, b) = (pixel as u32 >> 11, pixel as u32 >> 5 & 63, pixel as u32 & 31);
    (r << 3 | r >> 2) << 16 | (g << 2 | g >> 4) << 8 | (b << 3 | b >> 2)
}
