//! The BIOS: the interrupt table and stubs, the BIOS data area, and INT 10h (video), 11h, 12h, 13h, 15h, 16h (keyboard),
//! 1Ah (time), 33h (mouse driver, see mouse.rs).

use super::timer::{DEFAULT_8, DEFAULT_9, DEFAULT_IRET};
use super::{BIOS, Dos, EXTENDED_KB, Host};
use crate::vm::Reg;

/// Vectors with a service; every other one points at a plain `iret`.
const SERVED: [u8; 18] =
    [0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x1A, 0x1C, 0x20, 0x21, 0x23, 0x24, 0x27, 0x29, 0x2F, 0x33];
const TICKS: usize = 0x46C;

impl<H: Host> Dos<H> {
    pub(super) fn install_bios(&mut self) {
        // VMMCALL or VMCALL, then iret or retf
        let (stub, far) = (self.machine.call_stub(0xCF), self.machine.call_stub(0xCB));
        let ram = self.machine.memory.ram();
        let base = (BIOS as usize) << 4;
        for vector in 0..256usize {
            ram[base + vector * 4..base + vector * 4 + 4].copy_from_slice(&stub);
        }
        ram[base + DEFAULT_IRET as usize] = 0xCF;
        // the XMS entry: a short jump over a signature, then the call and a far return
        let entry = base + super::xms::ENTRY as usize;
        ram[entry..entry + 5].copy_from_slice(&[0xEB, 0x03, 0x90, 0x90, 0x90]);
        ram[entry + 5..entry + 9].copy_from_slice(&far);
        // INT 8 until a program hooks it: int 1Ch (the user timer tick); push ax; mov al,60h; out 20h,al; pop ax; iret
        let tick = [0xCD, 0x1C, 0x50, 0xB0, 0x60, 0xE6, 0x20, 0x58, 0xCF];
        ram[base + DEFAULT_8 as usize..base + DEFAULT_8 as usize + tick.len()].copy_from_slice(&tick);
        // INT 9 likewise ends its interrupt, for a program's handler that chains to it
        let key = [0x50, 0xB0, 0x61, 0xE6, 0x20, 0x58, 0xCF];
        ram[base + DEFAULT_9 as usize..base + DEFAULT_9 as usize + key.len()].copy_from_slice(&key);
        for vector in 0..256usize {
            let offset = match vector {
                8 => DEFAULT_8,
                9 => DEFAULT_9,
                _ if SERVED.contains(&(vector as u8)) => vector as u16 * 4,
                _ => DEFAULT_IRET,
            };
            ram[vector * 4..vector * 4 + 2].copy_from_slice(&offset.to_le_bytes());
            ram[vector * 4 + 2..vector * 4 + 4].copy_from_slice(&BIOS.to_le_bytes());
        }
        let data = |ram: &mut [u8], at: usize, value: &[u8]| ram[at..at + value.len()].copy_from_slice(value);
        data(ram, 0x410, &0x0021u16.to_le_bytes()); // equipment: a floppy drive, 80x25 colour
        data(ram, 0x413, &640u16.to_le_bytes()); // memory in KiB
        data(ram, 0x449, &[3]); // video mode
        data(ram, 0x463, &0x3D4u16.to_le_bytes()); // CRT controller port
        data(ram, 0x44A, &80u16.to_le_bytes());
        data(ram, 0x484, &[24]); // rows - 1
        data(ram, 0x485, &16u16.to_le_bytes()); // character height
    }

    /// The BIOS tick counter (18.2 Hz since start) lives in the data area, where programs read it.
    pub(super) fn update_ticks(&mut self) {
        let ticks = (crate::cpu::ticks() * 1821 / 10_000) as u32;
        if let Some(word) = self.guest(0x40, 0x6C, 4) {
            word.copy_from_slice(&ticks.to_le_bytes());
        }
        debug_assert_eq!(TICKS, 0x46C);
    }

    pub(super) fn service(&mut self, vector: u8) {
        match vector {
            0x10 => self.video(),
            0x11 => self.put(Reg::Ax, 0x0021),
            0x12 => self.put(Reg::Ax, 640),
            0x13 => self.disk_service(),
            0x14 | 0x17 => {
                self.set_ah(1); // failed: no disk, no port
                self.carry(true);
            }
            0x15 => self.system(),
            0x16 => self.keyboard(),
            0x1A => self.clock(),
            0x1C | 0x23 | 0x24 => self.pass_up(vector as usize),
            0x20 | 0x27 => self.end_program(0),
            0x21 => self.dos(),
            0x29 => {
                let c = self.al();
                self.out(&[c]);
            }
            0x2F => self.multiplex(),
            0x33 => self.mouse_service(),
            _ => {}
        }
    }

    /// Sets a BIOS video mode: the text modes are the console, mode 13h the screen; others are not there yet.
    pub(super) fn set_video_mode(&mut self, mode: u8) -> Result<(), &'static str> {
        match mode {
            2 | 3 | 7 => {
                self.leave_graphics();
                self.text_mode_set();
            }
            0x13 => self.enter_graphics()?,
            4..=6 => self.enter_cga(mode)?,
            _ => return Err("this program wants a graphics mode that is not supported yet"),
        }
        if let Some(byte) = self.guest(0x40, 0x49, 2) {
            byte.copy_from_slice(&[mode, columns(mode)]);
        }
        Ok(())
    }

    fn video(&mut self) {
        match self.ah() {
            0x00 => {
                let mode = self.al() & 0x7F;
                if let Err(message) = self.set_video_mode(mode) {
                    self.leave_graphics();
                    self.out(alloc::format!("\r\n{message}\r\n").as_bytes());
                    self.exit = Some(0xFF);
                }
            }
            0x4F => self.vbe_service(),
            0x02 => self.cursor = ((self.reg(Reg::Dx) >> 8) as u8, self.reg(Reg::Dx) as u8),
            // text cells only: in a graphics mode B800 holds pixels
            0x06 | 0x07 if self.vga.mode == 3 => {
                let (cx, dx) = (self.reg(Reg::Cx), self.reg(Reg::Dx));
                let (attribute, lines) = ((self.reg(Reg::Bx) >> 8) as u8, self.al() as usize);
                self.text_scroll(
                    (cx >> 8) as usize,
                    (cx & 0xFF) as usize,
                    (dx >> 8) as usize,
                    (dx & 0xFF) as usize,
                    lines,
                    attribute,
                    self.ah() == 6,
                );
            }
            0x08 => {
                let cell = self.text_read();
                self.put(Reg::Ax, cell);
            }
            0x03 => {
                let (row, column) = self.cursor;
                self.put(Reg::Dx, (row as u16) << 8 | column as u16);
                self.put(Reg::Cx, 0x0607);
            }
            0x09 | 0x0A => {
                let (c, count) = (self.al(), self.reg(Reg::Cx).min(2000));
                if self.text.screen && self.vga.mode == 3 {
                    let attribute = (self.ah() == 9).then(|| self.reg(Reg::Bx) as u8);
                    self.text_write(c, attribute, count as usize);
                } else {
                    for _ in 0..count {
                        self.out(&[c]);
                    }
                }
            }
            0x0E => {
                let c = self.al();
                self.out(&[c]);
            }
            0x0C | 0x0D => self.pixel(self.ah() == 0x0C),
            0x10 => {
                self.vga_service();
            }
            0x0F => {
                let mode = self.vga.mode;
                let columns = self.guest(0x40, 0x4A, 1).map_or(80, |byte| byte[0]);
                self.put(Reg::Ax, (columns as u16) << 8 | mode as u16);
                self.put(Reg::Bx, self.reg(Reg::Bx) & 0x00FF);
            }
            0x13 => {
                let (segment, offset, length) =
                    (self.reg(Reg::Es), self.reg(Reg::Bp), self.reg(Reg::Cx).min(4096) as usize);
                if let Some(text) = self.client(segment, offset, length) {
                    let text = text.to_vec();
                    self.out(&text);
                }
            }
            ah => {
                self.video_info(ah); // fonts, pages and the rest are ignored
            }
        }
    }

    /// INT 10h 0Ch (write) and 0Dh (read) a pixel, in mode 13h and the CGA modes.
    fn pixel(&mut self, write: bool) {
        let (x, y, colour) = (self.reg(Reg::Cx) as usize, self.reg(Reg::Dx) as usize, self.al());
        let found = if super::cga::is_cga(self.vga.mode) {
            self.cga_pixel(x, y, write.then_some(colour))
        } else if self.vga.mode == 0x13 && x < 320 && y < 200 {
            self.guest(0xA000, (y * 320 + x) as u16, 1).map_or(0, |pixel| {
                if write {
                    pixel[0] = colour;
                }
                pixel[0]
            })
        } else {
            0
        };
        if !write {
            self.set_al(found);
        }
    }

    fn system(&mut self) {
        match self.ah() {
            // memory that an XMS block was taken from is not offered a second time
            0x88 => self.put(Reg::Ax, if self.xms.used() { 0 } else { EXTENDED_KB.min(0xFFFF) as u16 }),
            0x87 => self.move_extended(),
            0xE8 => {
                // E801: 1 to 16 MiB in KiB, above 16 MiB in 64 KiB blocks
                let low = EXTENDED_KB.min(15 * 1024) as u16;
                let high = (EXTENDED_KB.saturating_sub(15 * 1024) / 64) as u16;
                if self.al() == 1 {
                    for (reg, v) in [(Reg::Ax, low), (Reg::Cx, low), (Reg::Bx, high), (Reg::Dx, high)] {
                        self.put(reg, v);
                    }
                } else {
                    self.set_ah(0x86);
                    self.carry(true);
                }
            }
            0x86 => self.wait_microseconds(),
            _ => {
                self.set_ah(0x86); // not supported
                self.carry(true);
            }
        }
    }

    fn keyboard(&mut self) {
        match self.ah() {
            0x00 | 0x10 => {
                match self.read_key(true) {
                    Some((ascii, scan)) => self.put(Reg::Ax, (scan as u16) << 8 | ascii as u16),
                    None => self.exit = Some(0xFF), // the user stopped the program while it waited
                }
            }
            0x01 | 0x11 => match self.peek_key() {
                Some((ascii, scan)) => {
                    self.put(Reg::Ax, (scan as u16) << 8 | ascii as u16);
                    self.zero(false);
                }
                None => self.zero(true),
            },
            0x02 => {
                self.pump_keys();
                let flags = self.shift_flags();
                self.set_al(flags as u8);
            }
            0x12 => {
                self.pump_keys();
                let flags = self.shift_flags();
                self.put(Reg::Ax, flags);
            }
            0x05 => {
                let cx = self.reg(Reg::Cx);
                let stored = self.push_key(cx as u8, (cx >> 8) as u8);
                self.set_al(!stored as u8);
            }
            _ => {}
        }
    }

    fn clock(&mut self) {
        match self.ah() {
            0x00 => {
                let ticks = (crate::cpu::ticks() * 1821 / 10_000) as u32;
                self.put(Reg::Cx, (ticks >> 16) as u16);
                self.put(Reg::Dx, ticks as u16);
                self.set_al(0);
            }
            // the real time clock, in BCD: the time (02h) and the date (04h)
            0x02 => {
                let (hour, minute, second) = super::int21::time();
                self.put(Reg::Cx, (bcd(hour) as u16) << 8 | bcd(minute) as u16);
                self.put(Reg::Dx, (bcd(second) as u16) << 8);
                self.carry(false);
            }
            0x04 => {
                let (year, month, day, _) = super::int21::date();
                self.put(Reg::Cx, (bcd((year / 100) as u8) as u16) << 8 | bcd((year % 100) as u8) as u16);
                self.put(Reg::Dx, (bcd(month) as u16) << 8 | bcd(day) as u16);
                self.carry(false);
            }
            _ => self.carry(true),
        }
    }

    /// INT 15h 86h: waits CX:DX microseconds; the screen and the sound go on, Ctrl+C ends the wait.
    fn wait_microseconds(&mut self) {
        let wait = (self.reg(Reg::Cx) as u64) << 16 | self.reg(Reg::Dx) as u64;
        let per_us = (crate::cpu::tsc_per_second() / 1_000_000).max(1);
        let start = crate::cpu::rdtsc();
        loop {
            let now = crate::cpu::rdtsc();
            // also for a program that waits in many short steps: keys, screen and sound every 10 ms
            if now.saturating_sub(self.serviced) / per_us >= 10_000 {
                self.serviced = now;
                self.pump_keys();
                self.present();
                self.audio_pump();
            }
            if self.host.stop() {
                self.exit = Some(0xFF);
                break;
            }
            let left = wait.saturating_sub(now.saturating_sub(start) / per_us);
            if left == 0 {
                break;
            }
            // idling sleeps to the next host tick (10 ms): the rest of a wait is spun
            if left > 10_000 {
                self.host.idle();
            } else {
                core::hint::spin_loop();
            }
        }
        self.carry(false);
    }
}

/// The columns of a video mode (BIOS data 40:4Ah).
fn columns(mode: u8) -> u8 {
    if matches!(mode, 4 | 5 | 0x13) { 40 } else { 80 }
}

fn bcd(value: u8) -> u8 {
    (value / 10) << 4 | value % 10
}
