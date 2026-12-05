//! PCI configuration space through ports 0xCF8/0xCFC.

use crate::println;
use crate::sync::Lock;
use core::arch::asm;

static PORTS: Lock<()> = Lock::new(());

fn outl(port: u16, value: u32) {
    unsafe { asm!("out dx, eax", in("dx") port, in("eax") value, options(nostack)) }
}

fn inl(port: u16) -> u32 {
    let value: u32;
    unsafe { asm!("in eax, dx", out("eax") value, in("dx") port, options(nostack)) }
    value
}

#[derive(Clone, Copy)]
pub struct Function(u32);

impl Function {
    pub fn read(self, reg: u32) -> u32 {
        let _ports = PORTS.lock();
        outl(0xCF8, self.0 | (reg & 0xFC));
        inl(0xCFC)
    }

    pub fn write(self, reg: u32, value: u32) {
        let _ports = PORTS.lock();
        outl(0xCF8, self.0 | (reg & 0xFC));
        outl(0xCFC, value);
    }

    /// bus, device, function
    pub fn location(self) -> (u32, u32, u32) {
        (self.0 >> 16 & 0xFF, self.0 >> 11 & 31, self.0 >> 8 & 7)
    }

    /// class, subclass and programming interface
    pub fn class(self) -> u32 {
        self.read(8) >> 8
    }
}

pub fn for_each(mut visit: impl FnMut(Function)) {
    for bus in 0..256u32 {
        for device in 0..32u32 {
            let base = 0x8000_0000 | bus << 16 | device << 11;
            if Function(base).read(0) & 0xFFFF == 0xFFFF {
                continue;
            }
            let functions = if Function(base).read(0x0C) & 0x80_0000 != 0 { 8 } else { 1 };
            for f in 0..functions {
                let function = Function(base | f << 8);
                if function.read(0) & 0xFFFF != 0xFFFF {
                    visit(function);
                }
            }
        }
    }
}

pub fn list() {
    for_each(|f| {
        let id = f.read(0);
        println!("{}:{}.{}  {:x}:{:x}  class {:x}", f.0 >> 16 & 0xFF, f.0 >> 11 & 31, f.0 >> 8 & 7,
                 id & 0xFFFF, id >> 16, f.class());
    });
}
