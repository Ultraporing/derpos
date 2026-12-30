//! Expanded memory (EMS 4.0, what EMM386 gives): programs ask INT 67h for pages of 16 KiB and map them, one to four at
//! a time, into a window of 64 KiB at E000:0000. A mapping is a copy: what a page held in the window is written back to
//! its store when another one takes its place. The driver is announced the usual way, by the device name "EMMXXXX0"
//! at offset 0Ah of the segment INT 67h points to.

use super::{Dos, Host};
use crate::vm::Reg;
use alloc::vec::Vec;

pub(super) const SEGMENT: u16 = 0xF100;
pub(super) const FRAME: u16 = 0xE000;
const PAGE: usize = 16 * 1024;
const TOTAL_PAGES: usize = 512; // 8 MiB
const MAX_HANDLES: usize = 64;

#[derive(Default)]
struct Handle {
    open: bool,
    pages: Vec<u8>, // PAGE bytes each, in one block
    saved: [(u16, u16); 4],
}

#[derive(Default)]
pub struct Ems {
    handles: Vec<Handle>,
    /// What each of the four window pages shows now: (handle, logical page), or none.
    mapped: [Option<(u16, u16)>; 4],
    used: usize,
}

const OK: u8 = 0;
const BAD_HANDLE: u8 = 0x83;
const BAD_FUNCTION: u8 = 0x84;
const NO_HANDLES: u8 = 0x85;
const NOT_ENOUGH_TOTAL: u8 = 0x87;
const NOT_ENOUGH_FREE: u8 = 0x88;
const ZERO_PAGES: u8 = 0x89;
const BAD_LOGICAL: u8 = 0x8A;
const BAD_PHYSICAL: u8 = 0x8B;

impl Ems {
    fn pages_of(&self, handle: u16) -> usize {
        self.handles.get(handle as usize).filter(|h| h.open).map_or(0, |h| h.pages.len() / PAGE)
    }

    fn is_open(&self, handle: u16) -> bool {
        self.handles.get(handle as usize).is_some_and(|h| h.open)
    }
}

impl<H: Host> Dos<H> {
    pub(super) fn install_ems(&mut self) {
        let base = (SEGMENT as usize) << 4;
        let stub = self.machine.call_stub(0xCF); // and iret
        let ram = self.machine.memory.ram();
        ram[base..base + 4].copy_from_slice(&stub);
        ram[base + 0x0A..base + 0x12].copy_from_slice(b"EMMXXXX0");
        ram[0x67 * 4..0x67 * 4 + 4].copy_from_slice(&[0, 0, SEGMENT as u8, (SEGMENT >> 8) as u8]);
    }

    fn ems_status(&mut self, code: u8) {
        let ax = self.reg(Reg::Ax);
        self.put(Reg::Ax, ax & 0x00FF | (code as u16) << 8);
    }

    /// Writes the pages of the window back and forgets the mapping of window page `slot`.
    fn ems_unmap(&mut self, slot: usize) {
        let Some((handle, logical)) = self.ems.mapped[slot].take() else { return };
        let frame = ((FRAME as usize) << 4) + slot * PAGE;
        let copy = self.machine.memory.ram()[frame..frame + PAGE].to_vec();
        if let Some(h) = self.ems.handles.get_mut(handle as usize).filter(|h| h.open) {
            let at = logical as usize * PAGE;
            if let Some(target) = h.pages.get_mut(at..at + PAGE) {
                target.copy_from_slice(&copy);
            }
        }
    }

    fn ems_map(&mut self, slot: usize, handle: u16, logical: u16) -> u8 {
        if slot > 3 {
            return BAD_PHYSICAL;
        }
        if logical == 0xFFFF {
            self.ems_unmap(slot);
            return OK;
        }
        if !self.ems.is_open(handle) {
            return BAD_HANDLE;
        }
        if logical as usize >= self.ems.pages_of(handle) {
            return BAD_LOGICAL;
        }
        self.ems_unmap(slot);
        let frame = ((FRAME as usize) << 4) + slot * PAGE;
        let at = logical as usize * PAGE;
        let page = self.ems.handles[handle as usize].pages[at..at + PAGE].to_vec();
        self.machine.memory.ram()[frame..frame + PAGE].copy_from_slice(&page);
        self.ems.mapped[slot] = Some((handle, logical));
        OK
    }

    /// INT 67h.
    pub(super) fn ems_service(&mut self) {
        let status = match self.ah() {
            0x40 => OK,
            0x41 => {
                self.put(Reg::Bx, FRAME);
                OK
            }
            0x42 => {
                self.put(Reg::Bx, (TOTAL_PAGES - self.ems.used) as u16);
                self.put(Reg::Dx, TOTAL_PAGES as u16);
                OK
            }
            0x43 => {
                let pages = self.reg(Reg::Bx) as usize;
                if pages == 0 {
                    ZERO_PAGES
                } else if pages > TOTAL_PAGES {
                    NOT_ENOUGH_TOTAL
                } else if pages > TOTAL_PAGES - self.ems.used {
                    NOT_ENOUGH_FREE
                } else {
                    let slot = self.ems.handles.iter().position(|h| !h.open);
                    let index = match slot {
                        Some(i) => i,
                        None if self.ems.handles.len() < MAX_HANDLES => {
                            self.ems.handles.push(Handle::default());
                            self.ems.handles.len() - 1
                        }
                        None => return self.ems_status(NO_HANDLES),
                    };
                    self.ems.handles[index] =
                        Handle { open: true, pages: alloc::vec![0; pages * PAGE], saved: [(0, 0xFFFF); 4] };
                    self.ems.used += pages;
                    self.put(Reg::Dx, index as u16);
                    OK
                }
            }
            0x44 => {
                let (slot, logical, handle) = (self.al() as usize, self.reg(Reg::Bx), self.reg(Reg::Dx));
                self.ems_map(slot, handle, logical)
            }
            0x45 => {
                let handle = self.reg(Reg::Dx);
                if !self.ems.is_open(handle) {
                    BAD_HANDLE
                } else {
                    for slot in 0..4 {
                        if self.ems.mapped[slot].is_some_and(|m| m.0 == handle) {
                            self.ems.mapped[slot] = None;
                        }
                    }
                    let pages = self.ems.pages_of(handle);
                    self.ems.used -= pages;
                    self.ems.handles[handle as usize] = Handle::default();
                    OK
                }
            }
            0x46 => {
                self.set_al(0x40);
                OK
            }
            0x47 => {
                let handle = self.reg(Reg::Dx);
                if !self.ems.is_open(handle) {
                    BAD_HANDLE
                } else {
                    self.ems.handles[handle as usize].saved = self.ems.mapped.map(|m| m.unwrap_or((0, 0xFFFF)));
                    OK
                }
            }
            0x48 => {
                let handle = self.reg(Reg::Dx);
                if !self.ems.is_open(handle) {
                    BAD_HANDLE
                } else {
                    let saved = self.ems.handles[handle as usize].saved;
                    for (slot, (h, l)) in saved.into_iter().enumerate() {
                        self.ems_map(slot, h, l);
                    }
                    OK
                }
            }
            0x4B => {
                let open = self.ems.handles.iter().filter(|h| h.open).count() as u16;
                self.put(Reg::Bx, open);
                OK
            }
            0x4C => {
                let handle = self.reg(Reg::Dx);
                if !self.ems.is_open(handle) {
                    BAD_HANDLE
                } else {
                    let pages = self.ems.pages_of(handle) as u16;
                    self.put(Reg::Bx, pages);
                    OK
                }
            }
            0x4D => {
                let (segment, offset) = (self.reg(Reg::Es), self.reg(Reg::Di));
                let list: Vec<(u16, u16)> = (0..self.ems.handles.len() as u16)
                    .filter(|&h| self.ems.is_open(h))
                    .map(|h| (h, self.ems.pages_of(h) as u16))
                    .collect();
                if let Some(out) = self.client(segment, offset, list.len() * 4) {
                    for (i, (h, p)) in list.iter().enumerate() {
                        out[i * 4..i * 4 + 2].copy_from_slice(&h.to_le_bytes());
                        out[i * 4 + 2..i * 4 + 4].copy_from_slice(&p.to_le_bytes());
                    }
                }
                self.put(Reg::Bx, list.len() as u16);
                OK
            }
            0x4E => match self.al() {
                0 | 2 => {
                    let (segment, offset) = (self.reg(Reg::Es), self.reg(Reg::Di));
                    let state = self.ems.mapped.map(|m| m.unwrap_or((0, 0xFFFF)));
                    if let Some(out) = self.client(segment, offset, 16) {
                        for (i, (h, l)) in state.iter().enumerate() {
                            out[i * 4..i * 4 + 2].copy_from_slice(&h.to_le_bytes());
                            out[i * 4 + 2..i * 4 + 4].copy_from_slice(&l.to_le_bytes());
                        }
                    }
                    OK
                }
                1 => {
                    let (segment, offset) = (self.reg(Reg::Ds), self.reg(Reg::Si));
                    if let Some(raw) = self.client(segment, offset, 16).map(|r| r.to_vec()) {
                        for slot in 0..4 {
                            let h = u16::from_le_bytes([raw[slot * 4], raw[slot * 4 + 1]]);
                            let l = u16::from_le_bytes([raw[slot * 4 + 2], raw[slot * 4 + 3]]);
                            self.ems_map(slot, h, l);
                        }
                    }
                    OK
                }
                3 => {
                    self.set_al(16);
                    OK
                }
                _ => BAD_FUNCTION,
            },
            0x58 => match self.al() {
                // the physical page addresses: four entries of (segment, page number)
                0 => {
                    let (segment, offset) = (self.reg(Reg::Es), self.reg(Reg::Di));
                    if let Some(out) = self.client(segment, offset, 16) {
                        for slot in 0..4u16 {
                            out[slot as usize * 4..slot as usize * 4 + 2]
                                .copy_from_slice(&(FRAME + slot * 0x400).to_le_bytes());
                            out[slot as usize * 4 + 2..slot as usize * 4 + 4].copy_from_slice(&slot.to_le_bytes());
                        }
                    }
                    self.put(Reg::Cx, 4);
                    OK
                }
                1 => {
                    self.put(Reg::Cx, 4);
                    OK
                }
                _ => BAD_FUNCTION,
            },
            _ => BAD_FUNCTION,
        };
        self.ems_status(status);
    }
}
