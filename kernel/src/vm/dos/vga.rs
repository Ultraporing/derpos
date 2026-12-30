//! The VGA card as far as mode 13h (320x200, 256 colours, one byte per pixel at A000:0000) needs it: the DAC palette
//! on ports 3C6 to 3C9, the retrace bit of port 3DA (timed, 70 frames a second) and the picture itself. The
//! guest writes the video memory, which is plain guest RAM; the host copies it scaled to the screen about 60 times
//! a second. Needs the text mode console (it owns the frame buffer; a window of the desktop comes later).

use super::super::memory::Block;
use super::{Dos, Host};
use crate::cpu;

const SIZE: usize = 320 * 200;
/// A frame of the card lasts 14.3 ms; the last part of it is the vertical retrace.
const FRAME_US: u64 = 14_286;
const RETRACE_US: u64 = 13_000;
const PRESENT_US: u64 = 16_000;

const REG_SEQ: [u8; 8] = [0, 1, 0x0F, 0, 0x0E, 0, 0, 0];
const REG_CRTC: [u8; 32] = {
    let mut r = [0; 32];
    r[0x13] = 40;
    r
};
const WINDOW: u64 = 0xA_0000;
const PLANE: usize = 0x1_0000;

pub struct Vga {
    /// 3 text, 0x13 graphics.
    pub mode: u8,
    /// The VESA mode, if one is set (vbe.rs).
    pub vbe: Option<super::vbe::Active>,
    /// The colour select register of the CGA modes (cga.rs).
    pub(super) cga: u8,
    pub(super) palette: [[u8; 3]; 256],
    write_index: u8,
    read_index: u8,
    write_phase: u8,
    read_phase: u8,
    mask: u8,
    pub(super) last_shown: u64,
    /// Unchained (planar) memory: sequencer, graphics controller and CRT controller registers and the 4 planes.
    seq_index: u8,
    seq: [u8; 8],
    gc_index: u8,
    gc: [u8; 16],
    crtc_index: u8,
    crtc: [u8; 32],
    planes: Option<[Block; 4]>,
    /// What the window at A0000 shows now: a plane, or None for the linear memory.
    window: Option<usize>,
    /// Several planes were selected for writing: what the guest wrote to the first is copied to the others later.
    pending: Option<(u8, alloc::vec::Vec<u8>)>,
}

impl Vga {
    pub fn new() -> Vga {
        Vga {
            mode: 3,
            vbe: None,
            cga: 0,
            palette: default_palette(),
            write_index: 0,
            read_index: 0,
            write_phase: 0,
            read_phase: 0,
            mask: 0xFF,
            last_shown: 0,
            seq_index: 0,
            seq: REG_SEQ,
            gc_index: 0,
            gc: [0; 16],
            crtc_index: 0,
            crtc: REG_CRTC,
            planes: None,
            window: None,
            pending: None,
        }
    }

    pub fn reset_palette(&mut self) {
        self.palette = default_palette();
        self.last_shown = 0;
    }

    /// The palette as 0xRRGGBB, with the pixel mask applied.
    pub fn colours(&self) -> alloc::vec::Vec<u32> {
        let wide = |v: u8| ((v as u32) << 2 | (v as u32) >> 4) & 0xFF;
        (0..256usize)
            .map(|i| {
                let [r, g, b] = self.palette[i & self.mask as usize];
                wide(r) << 16 | wide(g) << 8 | wide(b)
            })
            .collect()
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
            if self.text.screen {
                for &b in bytes {
                    self.text_put(b);
                }
            } else {
                self.host.write(bytes);
            }
        }
    }

    /// Mode 13h: the host shows the picture (a window of the desktop, or the screen of the text console).
    pub(super) fn enter_graphics(&mut self) -> Result<(), &'static str> {
        // the same mode again keeps its window
        if self.vga.mode != 0x13 {
            self.leave_graphics();
            self.close_text_screen();
            self.host.graphics(true, 320, 200)?;
        }
        if let Some(ram) = self.guest(0xA000, 0, SIZE) {
            ram.fill(0);
        }
        self.vga.palette = default_palette();
        self.vga.mode = 0x13;
        self.vga.last_shown = 0;
        self.vga.seq = REG_SEQ;
        self.vga.crtc = REG_CRTC;
        self.vga.gc = [0; 16];
        self.vga.pending = None;
        self.vga.planes = match (Block::new(PLANE), Block::new(PLANE), Block::new(PLANE), Block::new(PLANE)) {
            (Ok(a), Ok(b), Ok(c), Ok(d)) => Some([a, b, c, d]),
            _ => None,
        };
        self.remap_window();
        Ok(())
    }

    pub(super) fn leave_graphics(&mut self) {
        if self.vga.mode != 3 {
            self.vga.mode = 3;
            self.vbe_leave();
            self.remap_window();
            self.vga.planes = None;
            self.host.graphics(false, 0, 0).ok();
        }
    }

    /// Hands the picture to the host if it is time (about 60 times a second).
    pub(super) fn present(&mut self) {
        if self.vga.mode == 3 {
            return self.present_text();
        }
        let now = microseconds();
        if now.saturating_sub(self.vga.last_shown) < PRESENT_US {
            return;
        }
        self.vga.last_shown = now;
        if let Some((width, height, rgb)) = self.vbe_picture() {
            return self.host.show(width, height, &rgb);
        }
        if super::cga::is_cga(self.vga.mode) {
            if let Some((width, height, rgb)) = self.cga_picture() {
                self.host.show(width, height, &rgb);
            }
            return;
        }
        self.flush_planes();
        let unchained = self.vga.seq[4] & 8 == 0;
        let picture = if unchained { self.planar_picture() } else { self.guest(0xA000, 0, SIZE).map(|p| p.to_vec()) };
        let Some(picture) = picture else { return };
        let table = self.vga.colours();
        let rgb: alloc::vec::Vec<u32> = picture.iter().map(|&p| table[p as usize]).collect();
        self.host.show(320, 200, &rgb);
    }

    pub(super) fn vga_in(&mut self, port: u16) -> Option<u32> {
        Some(match port {
            0x3DA => {
                let retrace = microseconds() % FRAME_US >= RETRACE_US;
                if retrace { 9 } else { 0 }
            }
            0x3C6 => self.vga.mask as u32,
            0x3C4 => self.vga.seq_index as u32,
            0x3C5 => self.vga.seq[self.vga.seq_index as usize] as u32,
            0x3CE => self.vga.gc_index as u32,
            0x3CF => self.vga.gc[self.vga.gc_index as usize] as u32,
            0x3D4 => self.vga.crtc_index as u32,
            0x3D5 => self.vga.crtc[self.vga.crtc_index as usize] as u32,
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

    /// Sets the window at A0000 to what the registers say: the linear memory (chained), or the plane that is written.
    fn remap_window(&mut self) {
        self.flush_planes();
        let chained = self.vga.mode != 0x13 || self.vga.seq[4] & 8 != 0 || self.vga.planes.is_none();
        let mask = self.vga.seq[2] & 0xF;
        let want = if chained { None } else { Some(mask.trailing_zeros().min(3) as usize) };
        if want == self.vga.window {
            return;
        }
        self.vga.window = want;
        for page in 0..PLANE / 4096 {
            let host = match (want, self.vga.planes.as_ref()) {
                (Some(plane), Some(planes)) => Some(planes[plane].phys() + (page * 4096) as u64),
                _ => None,
            };
            self.machine.memory.remap(WINDOW + (page * 4096) as u64, host);
        }
        if let (Some(plane), Some(planes)) = (want, self.vga.planes.as_mut()) {
            if mask.count_ones() > 1 {
                self.vga.pending = Some((mask, planes[plane].bytes().to_vec()));
            }
        }
    }

    /// Copies what the guest wrote while several planes were selected from the first of them to the others.
    fn flush_planes(&mut self) {
        let Some((mask, before)) = self.vga.pending.take() else { return };
        let Some(planes) = self.vga.planes.as_mut() else { return };
        let first = mask.trailing_zeros() as usize;
        let now = planes[first].bytes().to_vec();
        for plane in (first + 1..4).filter(|p| mask >> p & 1 != 0) {
            let target = planes[plane].bytes();
            for (i, (&a, &b)) in now.iter().zip(&before).enumerate() {
                if a != b {
                    target[i] = a;
                }
            }
        }
    }

    pub(super) fn vga_out(&mut self, port: u16, full: u32, bytes: u8) -> bool {
        let value = full as u8;
        match port {
            0x3C4..=0x3C5 | 0x3CE..=0x3CF | 0x3D4..=0x3D5 => {
                // an index, then data; a 16 bit write to the index port gives both (index in the low byte)
                let base = port & !1;
                if port & 1 == 0 {
                    self.indexed(base, false, value);
                    if bytes >= 2 {
                        self.indexed(base, true, (full >> 8) as u8);
                    }
                } else {
                    self.indexed(base, true, value);
                }
                return true;
            }
            0x3D9 => {
                self.vga.cga = value;
                self.vga.last_shown = 0;
            }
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

    /// The unchained picture: pixel x of a row is in plane x mod 4 at byte x / 4 from the start address.
    fn planar_picture(&mut self) -> Option<alloc::vec::Vec<u8>> {
        let start = (self.vga.crtc[0x0C] as usize) << 8 | self.vga.crtc[0x0D] as usize;
        let row = match self.vga.crtc[0x13] {
            0 => 80,
            offset => offset as usize * 2,
        };
        let planes = self.vga.planes.as_mut()?;
        let mut data: [&[u8]; 4] = [&[]; 4];
        let mut all = planes.iter_mut();
        for slot in data.iter_mut() {
            *slot = all.next()?.bytes();
        }
        let mut picture = alloc::vec![0u8; SIZE];
        for y in 0..200 {
            for x in 0..320 {
                let at = (start + y * row + (x >> 2)) & (PLANE - 1);
                picture[y * 320 + x] = data[x & 3][at];
            }
        }
        Some(picture)
    }

    fn indexed(&mut self, base: u16, data: bool, v: u8) {
        match (base, data) {
            (0x3C4, false) => self.vga.seq_index = v & 7,
            (0x3C4, true) => {
                self.vga.seq[self.vga.seq_index as usize] = v;
                if matches!(self.vga.seq_index, 2 | 4) {
                    self.remap_window();
                }
            }
            (0x3CE, false) => self.vga.gc_index = v & 15,
            (0x3CE, true) => self.vga.gc[self.vga.gc_index as usize] = v,
            (0x3D4, false) => self.vga.crtc_index = v & 31,
            (0x3D4, true) => self.vga.crtc[self.vga.crtc_index as usize] = v,
            _ => {}
        }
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
                let Some(table) = self.client(segment, offset, count * 3).map(|t| t.to_vec()) else { return true };
                if ax == 0x1012 {
                    for i in 0..count {
                        self.vga.palette[(first + i) & 0xFF] =
                            [table[i * 3] & 63, table[i * 3 + 1] & 63, table[i * 3 + 2] & 63];
                    }
                } else {
                    let out: alloc::vec::Vec<u8> =
                        (0..count).flat_map(|i| self.vga.palette[(first + i) & 0xFF]).collect();
                    if let Some(target) = self.client(segment, offset, out.len()) {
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
