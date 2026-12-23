//! The memory type range registers of a processor of a firmware guest. Windows does not start without them; nested
//! paging takes the memory types from the host, so they are only kept and read back. Uses nothing of the kernel, so
//! `derptool` tests it.

const CAP: u32 = 0xFE;
const DEF_TYPE: u32 = 0x2FF;
const VARIABLE: core::ops::RangeInclusive<u32> = 0x200..=0x20F;
const FIXED: [u32; 11] = [0x250, 0x258, 0x259, 0x268, 0x269, 0x26A, 0x26B, 0x26C, 0x26D, 0x26E, 0x26F];
/// Eight variable ranges, the fixed ones and write combining.
const CAPABILITIES: u64 = 0x508;

#[derive(Default)]
pub struct Mtrr {
    def_type: u64,
    variable: [u64; 16],
    fixed: [u64; 11],
}

/// Uncacheable, write combining, write through, write protected, write back.
fn is_type(t: u8) -> bool {
    matches!(t, 0 | 1 | 4..=6)
}

impl Mtrr {
    /// `None` if `msr` is none of these registers.
    pub fn read(&self, msr: u32) -> Option<u64> {
        match msr {
            CAP => Some(CAPABILITIES),
            DEF_TYPE => Some(self.def_type),
            m if VARIABLE.contains(&m) => self.variable.get((m - VARIABLE.start()) as usize).copied(),
            m => FIXED.iter().position(|&f| f == m).map(|i| self.fixed[i]),
        }
    }

    /// `None` if `msr` is none of these, `Some(false)` if the processor refuses `value`.
    pub fn write(&mut self, msr: u32, value: u64) -> Option<bool> {
        match msr {
            CAP => Some(false),
            DEF_TYPE => Some(self.set_def_type(value)),
            m if VARIABLE.contains(&m) => {
                let at = (m - VARIABLE.start()) as usize;
                // a base has a memory type in its low byte, a mask only the valid bit 11
                let valid = if at % 2 == 0 { is_type(value as u8) && value & 0xF00 == 0 } else { value & 0x7FF == 0 };
                if valid {
                    self.variable[at] = value;
                }
                Some(valid)
            }
            m => FIXED.iter().position(|&f| f == m).map(|i| {
                let valid = value.to_le_bytes().into_iter().all(is_type);
                if valid {
                    self.fixed[i] = value;
                }
                valid
            }),
        }
    }

    /// The default type, fixed ranges on (bit 10), everything on (bit 11).
    fn set_def_type(&mut self, value: u64) -> bool {
        let valid = value & !0xCFF == 0 && is_type(value as u8);
        if valid {
            self.def_type = value;
        }
        valid
    }
}
