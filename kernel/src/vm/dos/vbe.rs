//! VESA BIOS extensions (INT 10h AH=4Fh): the 256 colour and 16 bit modes of a VBE 2.0 card with a linear frame buffer.
//!
//! The video memory is a part of the guest's RAM behind its extended memory, so every access of the guest stays inside
//! its own memory. A protected mode program reaches it at its address (INT 31h 0800 for a DPMI one); the window of
//! 64 KiB at A0000 shows the bank function 05h chose. Scan line length, display start, palette and the protected mode
//! interface are in `vbe_display.rs`.

use super::{BIOS, Dos, Host, VIDEO, VIDEO_BYTES};
use crate::vm::Reg;
use alloc::vec::Vec;

#[derive(Clone, Copy)]
pub struct Mode {
    number: u16,
    pub(super) width: u16,
    pub(super) height: u16,
    /// Bytes per pixel: 1 with the palette, 2 as 5:6:5 bits.
    pub(super) bytes: u16,
}

const fn mode(number: u16, width: u16, height: u16, bytes: u16) -> Mode {
    Mode { number, width, height, bytes }
}

const MODES: [Mode; 7] = [
    mode(0x100, 640, 400, 1),
    mode(0x101, 640, 480, 1),
    mode(0x103, 800, 600, 1),
    mode(0x105, 1024, 768, 1),
    mode(0x111, 640, 480, 2),
    mode(0x114, 800, 600, 2),
    mode(0x117, 1024, 768, 2),
];
/// What the BIOS reports as the video mode while a VESA mode is set.
const BIOS_MODE: u8 = 0x62;
/// Where the mode list and the maker's name are in the BIOS segment.
const LIST: u16 = 0xB00;
const NAME: u16 = 0xB40;
const BANK: usize = 0x1_0000;
const WINDOW: usize = 0xA_0000;
/// The answers in AX: done, and refused.
const DONE: u16 = 0x004F;
const FAILED: u16 = 0x014F;
/// Mode number bits: use the linear frame buffer, keep the video memory.
const LINEAR: u16 = 0x4000;
const KEEP: u16 = 0x8000;

/// The mode that is set.
pub struct Active {
    pub(super) mode: Mode,
    linear: bool,
    bank: u16,
    /// The RAM below the window holds the bank for a host access that crosses the window's edge (`linear`).
    lent: bool,
    /// Bytes from one scan line to the next (4F06), and the byte of the video memory the picture starts at (4F07).
    pub(super) pitch: usize,
    pub(super) start: usize,
}

impl Active {
    /// Where the bank of the window is in the guest's RAM.
    fn base(&self) -> usize {
        VIDEO + self.bank as usize * BANK
    }
}

impl Mode {
    fn size(&self) -> usize {
        self.width as usize * self.height as usize * self.bytes as usize
    }

    fn fits(&self, (width, height): (usize, usize)) -> bool {
        self.width as usize <= width && self.height as usize <= height
    }

    /// The mode information block of function 01h.
    fn information(&self) -> [u8; 256] {
        let mut block = [0u8; 256];
        let mut word = |at: usize, v: u16| block[at..at + 2].copy_from_slice(&v.to_le_bytes());
        word(0, 0x9B); // supported, colour, graphics, linear frame buffer
        word(2, 7); // window A exists, readable, writable; there is no window B
        word(4, 64); // granularity and size in KiB
        word(6, 64);
        word(8, (WINDOW >> 4) as u16);
        word(16, self.width * self.bytes);
        word(18, self.width);
        word(20, self.height);
        block[22] = 8; // character cell
        block[23] = 16;
        block[24] = 1; // planes
        block[25] = self.bytes as u8 * 8;
        block[26] = 1; // banks (of the interleaved kind)
        block[27] = if self.bytes == 1 { 4 } else { 6 }; // packed pixels, direct colour
        block[29] = (VIDEO_BYTES / self.size() - 1).min(255) as u8; // further picture pages
        block[30] = 1;
        if self.bytes == 2 {
            block[31..37].copy_from_slice(&[5, 11, 6, 5, 5, 0]); // size and position of red, green, blue
        }
        block[40..44].copy_from_slice(&(VIDEO as u32).to_le_bytes());
        block
    }
}

impl<H: Host> Dos<H> {
    /// INT 10h AH=4Fh.
    pub(super) fn vbe_service(&mut self) {
        let bx = self.reg(Reg::Bx);
        let done = match self.al() {
            0x00 => self.vbe_information(),
            0x01 => {
                let number = self.reg(Reg::Cx) & 0x3FFF;
                match self.vbe_mode(number) {
                    Some(m) => self.vbe_answer(&m.information()),
                    None => false,
                }
            }
            0x02 => self.vbe_set(bx),
            0x03 => {
                let current = self.vga.vbe.as_ref().map(|a| a.mode.number | if a.linear { LINEAR } else { 0 });
                self.put(Reg::Bx, current.unwrap_or(self.vga.mode as u16));
                true
            }
            0x05 => self.vbe_window(bx),
            0x06 => self.vbe_scan_line(bx),
            0x07 => self.vbe_display_start(bx),
            0x09 => self.vbe_palette(bx),
            0x0A => self.vbe_protected_interface(bx),
            _ => return self.put(Reg::Ax, 0x0100), // not supported
        };
        self.put(Reg::Ax, if done { DONE } else { FAILED });
    }

    /// The mode of this number, if the host's screen has room for it.
    fn vbe_mode(&mut self, number: u16) -> Option<Mode> {
        let limit = self.host.graphics_limit();
        MODES.into_iter().find(|m| m.number == number && m.fits(limit))
    }

    /// Does this range of guest addresses touch the window at A0000 while it shows video memory?
    pub(super) fn in_window(&self, start: usize, length: usize) -> bool {
        self.vga.vbe.is_some() && length > 0 && start < WINDOW + BANK && start.saturating_add(length) > WINDOW
    }

    /// The guest's memory at a linear address, as the guest sees it: every access of the host's services comes here.
    /// In a VESA mode a range in the window at A0000 is one of the bank it shows. A range across an edge of the window
    /// is not in one piece there: the ordinary RAM below the window holds the bank until `window_return`.
    pub(super) fn linear(&mut self, start: usize, length: usize) -> Option<&mut [u8]> {
        self.window_return();
        let end = start.checked_add(length)?;
        let mut at = start;
        if self.in_window(start, length) {
            let active = self.vga.vbe.as_mut()?;
            let base = active.base();
            if start >= WINDOW && end <= WINDOW + BANK {
                at = base + (start - WINDOW);
            } else {
                active.lent = true;
                self.machine.memory.ram().copy_within(base..base + BANK, WINDOW);
            }
        }
        self.machine.memory.ram().get_mut(at..at + length)
    }

    /// Brings what the host wrote across an edge of the window into the bank (before anything else looks at it).
    pub(super) fn window_return(&mut self) {
        if let Some(active) = self.vga.vbe.as_mut().filter(|a| a.lent) {
            active.lent = false;
            let base = active.base();
            self.machine.memory.ram().copy_within(WINDOW..WINDOW + BANK, base);
        }
    }

    /// Copies an information block to the caller's ES:DI.
    fn vbe_answer(&mut self, block: &[u8]) -> bool {
        let (es, di) = (self.reg(Reg::Es), self.reg(Reg::Di));
        match self.client(es, di, block.len()) {
            Some(target) => {
                target.copy_from_slice(block);
                true
            }
            None => false,
        }
    }

    fn vbe_information(&mut self) -> bool {
        let limit = self.host.graphics_limit();
        let modes = MODES.iter().filter(|m| m.fits(limit));
        let list: Vec<u8> = modes.map(|m| m.number).chain([0xFFFF]).flat_map(u16::to_le_bytes).collect();
        let bios = (BIOS as usize) << 4;
        let ram = self.machine.memory.ram();
        for (at, bytes) in [(LIST, &list[..]), (NAME, b"DerpOS\0")] {
            ram[bios + at as usize..bios + at as usize + bytes.len()].copy_from_slice(bytes);
        }
        let mut block = [0u8; 256];
        block[..4].copy_from_slice(b"VESA");
        block[4..6].copy_from_slice(&0x0200u16.to_le_bytes());
        for (at, offset) in [(6, NAME), (14, LIST)] {
            block[at..at + 2].copy_from_slice(&offset.to_le_bytes());
            block[at + 2..at + 4].copy_from_slice(&BIOS.to_le_bytes());
        }
        block[18..20].copy_from_slice(&((VIDEO_BYTES / BANK) as u16).to_le_bytes());
        self.vbe_answer(&block)
    }

    fn vbe_set(&mut self, bx: u16) -> bool {
        let number = bx & 0x3FFF;
        if number < 0x100 {
            return self.set_video_mode(number as u8 & 0x7F).is_ok();
        }
        let Some(mode) = self.vbe_mode(number) else { return false };
        self.leave_graphics();
        self.close_text_screen();
        if self.host.graphics(true, mode.width as usize, mode.height as usize).is_err() {
            return false;
        }
        if bx & KEEP == 0 {
            self.machine.memory.ram()[VIDEO..VIDEO + VIDEO_BYTES].fill(0);
        }
        self.vga.reset_palette();
        self.vga.mode = BIOS_MODE;
        self.vga.vbe = Some(Active {
            mode,
            linear: bx & LINEAR != 0,
            bank: 0,
            lent: false,
            pitch: mode.width as usize * mode.bytes as usize,
            start: 0,
        });
        self.show_bank(Some(0));
        if let Some(bytes) = self.guest(0x40, 0x49, 2) {
            bytes.copy_from_slice(&[BIOS_MODE, (mode.width / 8).min(255) as u8]);
        }
        true
    }

    /// Ends the mode, if one is set: the window shows the guest's ordinary memory again.
    pub(super) fn vbe_leave(&mut self) {
        self.window_return();
        if self.vga.vbe.take().is_some() {
            self.show_bank(None);
        }
    }

    /// Function 05h: which bank the window at A0000 shows (BH = 0 sets, 1 asks; BL is the window).
    fn vbe_window(&mut self, bx: u16) -> bool {
        let wanted = self.reg(Reg::Dx);
        self.window_return();
        let Some(active) = self.vga.vbe.as_mut() else { return false };
        match bx {
            0x0000 if (wanted as usize) < VIDEO_BYTES / BANK => {
                active.bank = wanted;
                self.show_bank(Some(wanted));
                true
            }
            0x0100 => {
                let bank = active.bank;
                self.put(Reg::Dx, bank);
                true
            }
            _ => false,
        }
    }

    fn show_bank(&mut self, bank: Option<u16>) {
        for offset in (0..BANK).step_by(4096) {
            let page = WINDOW + offset;
            let from = bank.map_or(page, |b| VIDEO + b as usize * BANK + offset);
            self.machine.memory.alias(page as u64, from);
        }
    }
}

/// Is this range of guest addresses inside the video memory (what INT 31h 0800 may map)?
pub(super) fn in_video_memory(address: usize, bytes: usize) -> bool {
    address >= VIDEO && address.checked_add(bytes).is_some_and(|end| end <= VIDEO + VIDEO_BYTES)
}
