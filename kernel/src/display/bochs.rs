//! The standard VGA card of QEMU and Bochs (`-vga std`, `bochs-display`; PCI 1234:1111), driven through its
//! "dispi" registers: the size changes at once and the picture stays where the firmware had it, in the card's own
//! memory. Only the card that shows the firmware's framebuffer is taken, and nothing changes until a mode is asked
//! for. After the boot nothing else is needed: what is drawn is on the screen.

use crate::sync::Mutex;
use crate::{console, cpu, paging, pci, println, screen};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

static CARD: Mutex<Option<Bochs>> = Mutex::new(None);
static ACTIVE: AtomicBool = AtomicBool::new(false);

/// Registers, by number.
const ID: u16 = 0;
const XRES: u16 = 1;
const YRES: u16 = 2;
const BPP: u16 = 3;
const ENABLE: u16 = 4;
const VIRT_WIDTH: u16 = 6;
const X_OFFSET: u16 = 8;
const Y_OFFSET: u16 = 9;
/// The card's memory in units of 64 KiB.
const MEMORY_64K: u16 = 10;
const ENABLED: u16 = 1;
const LINEAR: u16 = 0x40;
const INDEX_PORT: u16 = 0x1CE;
const DATA_PORT: u16 = 0x1CF;
/// Where the registers are in the memory BAR 2.
const IN_BAR: u64 = 0x500;
const MAX_MEMORY: u64 = 256 << 20;

struct Bochs {
    /// The registers in memory; None: through the I/O ports.
    registers: Option<u64>,
    /// The card's memory: where the picture is.
    memory: u64,
    size: u64,
}

/// Where memory BAR `index` of a function points; None for an empty one or one of ports.
fn base(f: pci::Function, index: u32) -> Option<u64> {
    let low = f.read(0x10 + index * 4);
    if low & 1 != 0 {
        return None;
    }
    let high = if low >> 1 & 3 == 2 { u64::from(f.read(0x14 + index * 4)) } else { 0 };
    let base = high << 32 | u64::from(low & !0xF);
    (base != 0).then_some(base)
}

impl Bochs {
    fn matches(f: pci::Function) -> bool {
        f.read(0) == 0x1111_1234
    }

    /// Takes the card if the framebuffer at `screen` is in its memory, and maps that memory for fast writes.
    fn start(f: pci::Function, screen: u64) -> Option<Bochs> {
        let memory = base(f, 0)?;
        // no memory decode, no picture
        if f.read(4) & 2 == 0 {
            return None;
        }
        let mut card = Bochs { registers: base(f, 2).map(|b| crate::phys::phys_to_virt(b + IN_BAR)), memory, size: 0 };
        if !(0xB0C0..=0xB0C5).contains(&card.read(ID)) {
            return None;
        }
        card.size = (u64::from(card.read(MEMORY_64K)) << 16).min(MAX_MEMORY);
        if screen < memory || screen >= memory.saturating_add(card.size) {
            return None;
        }
        paging::map_write_combining(memory, card.size);
        Some(card)
    }

    fn read(&self, register: u16) -> u16 {
        match self.registers {
            // SAFETY: the card's register block, in the uncached part of the physical map
            Some(at) => unsafe { ((at + u64::from(register) * 2) as *const u16).read_volatile() },
            None => {
                cpu::outw(INDEX_PORT, register);
                cpu::inw(DATA_PORT)
            }
        }
    }

    fn write(&self, register: u16, value: u16) {
        match self.registers {
            // SAFETY: as in `read`
            Some(at) => unsafe { ((at + u64::from(register) * 2) as *mut u16).write_volatile(value) },
            None => {
                cpu::outw(INDEX_PORT, register);
                cpu::outw(DATA_PORT, value);
            }
        }
    }

    /// Can the card show this size? (It takes widths in steps of 8 pixels.)
    fn fits(&self, width: u32, height: u32) -> bool {
        width % 8 == 0 && u64::from(width) * u64::from(height) * 4 <= self.size
    }

    fn program(&self, width: u16, height: u16) {
        self.write(ENABLE, 0);
        self.write(XRES, width);
        self.write(YRES, height);
        self.write(BPP, 32);
        self.write(ENABLE, ENABLED | LINEAR);
        self.write(VIRT_WIDTH, width);
        self.write(X_OFFSET, 0);
        self.write(Y_OFFSET, 0);
    }

    /// Shows `width` x `height` at once; the result is the pixels from one row to the next. If the card does not
    /// take the size, the size before is set again.
    fn set_mode(&mut self, width: u32, height: u32) -> Option<u32> {
        if !self.fits(width, height) {
            return None;
        }
        let before = (self.read(XRES), self.read(YRES));
        self.program(width as u16, height as u16);
        let stride = u32::from(self.read(VIRT_WIDTH));
        let taken = (u32::from(self.read(XRES)), u32::from(self.read(YRES))) == (width, height);
        if taken && stride >= width && u64::from(stride) * u64::from(height) * 4 <= self.size {
            return Some(stride);
        }
        self.program(before.0, before.1);
        None
    }
}

pub fn active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

/// Takes the standard VGA card if the firmware draws on it; the mode stays. True if it was taken.
pub fn init() -> bool {
    let Some((screen, width, height, ..)) = console::framebuffer() else { return false };
    let mut found = None;
    pci::for_each(|f| {
        if found.is_none() && Bochs::matches(f) {
            found = Bochs::start(f, crate::phys::of(screen));
        }
    });
    let Some(card) = found else { return false };
    *CARD.lock() = Some(card);
    ACTIVE.store(true, Ordering::Release);
    println!("display: standard VGA {width}x{height}");
    true
}

/// Of `sizes`, those the card can show.
pub fn modes(sizes: impl Iterator<Item = (u32, u32)>) -> Vec<(u32, u32)> {
    let card = CARD.lock();
    sizes.filter(|&(width, height)| card.as_ref().is_some_and(|c| c.fits(width, height))).collect()
}

pub fn set_mode(width: u32, height: u32) -> Result<(), &'static str> {
    let Some((_, old_width, old_height, _, bgr)) = console::framebuffer() else { return Err("there is no picture") };
    if (old_width as u32, old_height as u32) == (width, height) {
        return Ok(());
    }
    let mut card = CARD.lock();
    let Some(card) = card.as_mut() else { return Err("there is no display card") };
    if !card.fits(width, height) {
        return Err("the card has no memory for this size, or the width is not a multiple of 8");
    }
    let Some(stride) = card.set_mode(width, height) else { return Err("the card did not take the new size") };
    let memory = crate::phys::ptr::<u32>(card.memory);
    console::use_framebuffer(memory, width as usize, height as usize, stride as usize, bgr);
    screen::resized();
    Ok(())
}
