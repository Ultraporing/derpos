//! Loading a program: the PSP and the environment, `.COM` (one segment) and `.EXE` (MZ with relocations).

use super::{Dos, FIRST, Host, TOP};
use crate::vm::Reg;
use alloc::string::String;
use alloc::vec::Vec;

const ENVIRONMENT: u16 = 0x0700;
/// The paragraphs from there to the program take 4 KiB; the variables may take this much of it.
const ENVIRONMENT_ROOM: usize = 2048;

/// The environment block: the variables of DOS, those the user gave (`NAME=value`, one replaces the DOS one of its
/// name) and the program's path. At most `ENVIRONMENT_ROOM` bytes of variables.
fn environment(given: &[String], name: &str) -> Vec<u8> {
    const DEFAULTS: [&str; 3] = ["COMSPEC=C:\\COMMAND.COM", "PATH=C:\\", "BLASTER=A220 I7 D1 H5 P330 T6"];
    let key = |v: &str| v.split('=').next().unwrap_or("").to_ascii_uppercase();
    let mut block: Vec<u8> = Vec::new();
    let kept = DEFAULTS.into_iter().filter(|d| !given.iter().any(|g| key(g) == key(d)));
    for variable in kept.chain(given.iter().map(String::as_str)) {
        let Some((_, value)) = variable.split_once('=') else { continue };
        let text = alloc::format!("{}={value}", key(variable));
        if text.bytes().all(|b| (32..127).contains(&b)) && block.len() + text.len() < ENVIRONMENT_ROOM {
            block.extend_from_slice(text.as_bytes());
            block.push(0);
        }
    }
    block.extend_from_slice(&[0, 1, 0]);
    let upper: String =
        name.chars().filter(|c| c.is_ascii_graphic()).map(|c| c.to_ascii_uppercase()).take(80).collect();
    block.extend_from_slice(alloc::format!("C:\\{upper}").as_bytes());
    block.push(0);
    block
}

fn word(data: &[u8], at: usize) -> Option<usize> {
    Some(u16::from_le_bytes([*data.get(at)?, *data.get(at + 1)?]) as usize)
}

impl<H: Host> Dos<H> {
    /// The PSP at `FIRST`, the environment block, and the registers common to both kinds of program.
    fn prepare(&mut self, name: &str, args: &str, length: u16) -> Result<(), String> {
        let psp = self.psp;
        let environment = environment(&self.host.variables(), name);
        let at = self.guest(ENVIRONMENT, 0, environment.len()).ok_or("no memory")?;
        at.copy_from_slice(&environment);
        let mut tail: Vec<u8> = Vec::new();
        if !args.is_empty() {
            tail.push(b' ');
            tail.extend(args.bytes().filter(|b| (32..127).contains(b)).take(125));
        }
        let page = self.guest(psp, 0, 0x100).ok_or("no memory")?;
        page.fill(0);
        page[0] = 0xCD; // int 20h
        page[1] = 0x20;
        page[2..4].copy_from_slice(&psp.saturating_add(length).to_le_bytes());
        page[0x2C..0x2E].copy_from_slice(&ENVIRONMENT.to_le_bytes());
        page[0x50..0x53].copy_from_slice(&[0xCD, 0x21, 0xCB]); // int 21h; retf
        page[0x80] = tail.len() as u8;
        page[0x81..0x81 + tail.len()].copy_from_slice(&tail);
        page[0x81 + tail.len()] = b'\r';
        self.blocks.push((psp, length));
        self.dta = (psp, 0x80);
        for r in [Reg::Ds, Reg::Es] {
            self.put(r, psp);
        }
        self.put(Reg::Flags, 0x202);
        self.put(Reg::Cx, 0xFF);
        Ok(())
    }

    pub(super) fn load(&mut self, program: &[u8], name: &str, args: &str) -> Result<(), String> {
        self.load_at(FIRST, TOP - FIRST, program, name, args)
    }

    /// Loads a program into the free block of `length` paragraphs at `psp`.
    pub(super) fn load_at(
        &mut self,
        psp: u16,
        length: u16,
        program: &[u8],
        name: &str,
        args: &str,
    ) -> Result<(), String> {
        self.psp = psp;
        self.prepare(name, args, length)?;
        if program.starts_with(b"MZ") {
            self.load_exe(program, psp, length)
        } else {
            let room = (length as usize * 16).min(0x10000);
            let top = room as u16;
            if program.len() > 0xFF00 || program.len() + 0x100 + 2 > room {
                return Err(String::from("a .COM program is at most 65280 bytes and must fit its memory"));
            }
            self.guest(psp, 0x100, program.len()).ok_or("no memory")?.copy_from_slice(program);
            if let Some(word) = self.guest(psp, top.wrapping_sub(2), 2) {
                word.fill(0); // `ret` ends up at PSP:0, which is int 20h
            }
            for r in [Reg::Cs, Reg::Ss] {
                self.put(r, psp);
            }
            self.put(Reg::Sp, top.wrapping_sub(2));
            self.put(Reg::Ip, 0x100);
            Ok(())
        }
    }

    fn load_exe(&mut self, program: &[u8], psp: u16, length: u16) -> Result<(), String> {
        let bad = || String::from("not a valid .EXE file");
        let (last, pages, relocations) =
            (word(program, 2).ok_or_else(bad)?, word(program, 4).ok_or_else(bad)?, word(program, 6).ok_or_else(bad)?);
        let header = word(program, 8).ok_or_else(bad)? * 16;
        let minimum = word(program, 0xA).ok_or_else(bad)?;
        let (ss, sp, ip, cs) = (word(program, 0xE), word(program, 0x10), word(program, 0x14), word(program, 0x16));
        let (Some(ss), Some(sp), Some(ip), Some(cs)) = (ss, sp, ip, cs) else { return Err(bad()) };
        let table = word(program, 0x18).ok_or_else(bad)?;
        let size = if last == 0 { pages * 512 } else { pages.saturating_sub(1) * 512 + last };
        let size = size.min(program.len());
        if header > size || header < 0x1C {
            return Err(bad());
        }
        let image = &program[header..size];
        let segment = psp.checked_add(0x10).ok_or_else(bad)?;
        let end = (segment as usize) * 16 + image.len() + minimum * 16;
        if end > (psp as usize + length as usize) * 16 {
            return Err(String::from("not enough memory (640 KiB) for this program"));
        }
        self.guest(segment, 0, image.len()).ok_or_else(bad)?.copy_from_slice(image);
        for i in 0..relocations.min(0x4000) {
            let (Some(offset), Some(relative)) = (word(program, table + i * 4), word(program, table + i * 4 + 2))
            else {
                return Err(bad());
            };
            let target = segment.wrapping_add(relative as u16);
            let cell = self.guest(target, offset as u16, 2).ok_or_else(bad)?;
            let fixed = u16::from_le_bytes([cell[0], cell[1]]).wrapping_add(segment);
            cell.copy_from_slice(&fixed.to_le_bytes());
        }
        self.put(Reg::Cs, segment.wrapping_add(cs as u16));
        self.put(Reg::Ip, ip as u16);
        self.put(Reg::Ss, segment.wrapping_add(ss as u16));
        self.put(Reg::Sp, sp as u16);
        Ok(())
    }
}
