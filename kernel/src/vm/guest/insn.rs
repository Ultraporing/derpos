//! The few instructions that reach a device register in memory (`MOV`, `MOVZX`, `MOVSX`), decoded from the guest's
//! code: the processor tells the address of the access, the instruction tells the register and the width. Everything
//! else stops the guest. The bytes are hostile. Uses nothing of the kernel, so `derptool` tests it.

/// What is stored into the device.
#[derive(Debug, PartialEq, Eq)]
pub enum Source {
    /// A general register (0 RAX .. 15 R15); `high`: AH, CH, DH or BH.
    Register {
        index: u8,
        high: bool,
    },
    Immediate(u64),
}

#[derive(Debug, PartialEq, Eq)]
pub enum Operation {
    /// Loads `size` bytes into `width` bytes of the register.
    Load {
        index: u8,
        high: bool,
        width: u8,
        signed: bool,
    },
    Store(Source),
}

#[derive(Debug, PartialEq, Eq)]
pub struct Instruction {
    pub operation: Operation,
    /// Bytes of memory accessed.
    pub size: u8,
    pub length: u8,
}

/// `INS` or `OUTS`.
#[derive(Debug, PartialEq, Eq)]
pub struct StringIo {
    pub out: bool,
    /// Bytes of one element.
    pub size: u8,
    pub repeat: bool,
    /// Width of RCX, RSI and RDI in bytes.
    pub address: u8,
    /// Segment register of the memory operand (0 ES .. 5 GS); `INS` always writes through ES.
    pub segment: usize,
}

/// Decodes the string port instruction at the start of `code`: `long` 64-bit code, else `big` for a 32-bit segment.
pub fn decode_string(code: &[u8], long: bool, big: bool) -> Option<StringIo> {
    let (mut narrow, mut other_address, mut repeat, mut segment) = (false, false, false, 3);
    let mut r = Reader { code, at: 0 };
    let opcode = loop {
        let b = r.byte()?;
        match b {
            0x66 => narrow = true,
            0x67 => other_address = true,
            0xF2 | 0xF3 => repeat = true,
            0x26 => segment = 0,
            0x2E => segment = 1,
            0x36 => segment = 2,
            0x3E => segment = 3,
            0x64 => segment = 4,
            0x65 => segment = 5,
            0x40..=0x4F if long => {}
            _ => break b,
        }
    };
    let out = match opcode {
        0x6C | 0x6D => false,
        0x6E | 0x6F => true,
        _ => return None,
    };
    let wide = if long || big { !narrow } else { narrow };
    let size = if opcode & 1 == 0 {
        1
    } else if wide {
        4
    } else {
        2
    };
    let address = match (long, big != other_address) {
        (true, _) => {
            if other_address {
                4
            } else {
                8
            }
        }
        (false, true) => 4,
        (false, false) => 2,
    };
    Some(StringIo { out, size, repeat, address, segment: if out { segment } else { 0 } })
}

struct Reader<'a> {
    code: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn byte(&mut self) -> Option<u8> {
        let b = *self.code.get(self.at).filter(|_| self.at < 15)?;
        self.at += 1;
        Some(b)
    }

    fn number(&mut self, bytes: u8) -> Option<u64> {
        let mut value = 0;
        for i in 0..bytes {
            value |= u64::from(self.byte()?) << (8 * i);
        }
        Some(value)
    }

    /// Passes over ModRM, SIB and displacement; the register field, and `None` for a register operand.
    fn operand(&mut self) -> Option<u8> {
        let modrm = self.byte()?;
        let (mode, rm) = (modrm >> 6, modrm & 7);
        if mode == 3 {
            return None;
        }
        let base = if rm == 4 { self.byte()? & 7 } else { rm };
        let displacement = match mode {
            1 => 1,
            2 => 4,
            _ if base == 5 => 4,
            _ => 0,
        };
        self.number(displacement)?;
        Some(modrm >> 3 & 7)
    }
}

/// Decodes the instruction at the start of `code`, as 64-bit code if `long`, else as 32-bit code.
pub fn decode(code: &[u8], long: bool) -> Option<Instruction> {
    let mut r = Reader { code, at: 0 };
    let (mut narrow, mut short_address, mut rex) = (false, false, None);
    let opcode = loop {
        let b = r.byte()?;
        match b {
            0x66 => narrow = true,
            0x67 => short_address = true,
            0x26 | 0x2E | 0x36 | 0x3E | 0x64 | 0x65 => {}
            0x40..=0x4F if long => {
                rex = Some(b);
                continue;
            }
            _ => break b,
        }
        rex = None; // a REX prefix counts only right before the opcode
    };
    let wide = rex.is_some_and(|x| x & 8 != 0);
    let full: u8 = if wide {
        8
    } else if narrow {
        2
    } else {
        4
    };
    // the register of the ModRM byte, or AH..BH for byte registers without REX
    let register = |field: u8, byte: bool| {
        if byte && rex.is_none() && field >= 4 {
            (field - 4, true)
        } else {
            (field | rex.map_or(0, |x| (x & 4) << 1), false)
        }
    };
    let (operation, size) = match opcode {
        0x88 | 0x89 => {
            let size = if opcode == 0x88 { 1 } else { full };
            let (index, high) = register(r.operand()?, size == 1);
            (Operation::Store(Source::Register { index, high }), size)
        }
        0x8A | 0x8B => {
            let size = if opcode == 0x8A { 1 } else { full };
            let (index, high) = register(r.operand()?, size == 1);
            (Operation::Load { index, high, width: size, signed: false }, size)
        }
        0xC6 | 0xC7 => {
            let size = if opcode == 0xC6 { 1 } else { full };
            if r.operand()? != 0 {
                return None;
            }
            let immediate = r.number(size.min(4))?;
            let immediate = if size == 8 { immediate as u32 as i32 as u64 } else { immediate };
            (Operation::Store(Source::Immediate(immediate)), size)
        }
        0x0F => {
            let second = r.byte()?;
            let size = match second {
                0xB6 | 0xBE => 1,
                0xB7 | 0xBF => 2,
                _ => return None,
            };
            let (index, high) = register(r.operand()?, false);
            (Operation::Load { index, high, width: full, signed: second >= 0xBE }, size)
        }
        // MOV between the accumulator and an absolute address
        0xA0..=0xA3 => {
            let size = if opcode & 1 == 0 { 1 } else { full };
            let address = match (long, short_address) {
                (true, false) => 8,
                (true, true) | (false, false) => 4,
                (false, true) => 2,
            };
            r.number(address)?;
            let operation = if opcode < 0xA2 {
                Operation::Load { index: 0, high: false, width: size, signed: false }
            } else {
                Operation::Store(Source::Register { index: 0, high: false })
            };
            (operation, size)
        }
        _ => return None,
    };
    Some(Instruction { operation, size, length: r.at as u8 })
}

/// The register after a load of `value` (`size` bytes of memory) into `width` bytes of `old`.
pub fn loaded(old: u64, value: u64, size: u8, width: u8, high: bool, signed: bool) -> u64 {
    let shift = 64 - u32::from(size.clamp(1, 8)) * 8;
    let value = if signed { ((value << shift) as i64 >> shift) as u64 } else { value & (u64::MAX >> shift) };
    match width {
        1 if high => old & !0xFF00 | (value & 0xFF) << 8,
        1 => old & !0xFF | value & 0xFF,
        2 => old & !0xFFFF | value & 0xFFFF,
        4 => value & 0xFFFF_FFFF,
        _ => value,
    }
}

/// `MOV CR8, reg` at the start of `code` (64-bit code): the register and the length.
pub fn decode_cr8_write(code: &[u8]) -> Option<(u8, u8)> {
    let mut r = Reader { code, at: 0 };
    // REX.R makes the control register field 8 and up
    let rex = r.byte()?;
    if rex & 0xF4 != 0x44 || r.byte()? != 0x0F || r.byte()? != 0x22 {
        return None;
    }
    let modrm = r.byte()?;
    (modrm >> 3 & 7 == 0).then_some((modrm & 7 | (rex & 1) << 3, r.at as u8))
}
