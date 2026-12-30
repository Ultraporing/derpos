//! The starting states of a processor with an operating system of its own, beyond the real mode machine.

use super::Control;

impl Control {
    /// Puts the guest into 64-bit mode with the identity tables at `cr3` and the boot GDT at `gdt`.
    pub fn long_mode(&mut self, cr3: u64, gdt: u64) {
        self.whole_machine();
        self.set_descriptor(1, 0x10, 0xA9B, u32::MAX, 0);
        for data in [0, 2, 3, 4, 5] {
            self.set_descriptor(data, 0x18, 0xC93, u32::MAX, 0);
        }
        self.set_descriptor(6, 0, 0, 0x1F, gdt);
        self.set_descriptor(8, 0, 0, 0, 0);
        self.set_cr4(0x20); // PAE
        self.set_cr3(cr3);
        self.set_cr0(0x8000_0031); // PG NE ET PE
        self.set_efer(0x500); // LMA LME
        self.set_cpl(0);
    }

    /// The state of a processor out of reset: real mode, at 16 bytes below 4 GiB.
    pub fn reset_vector(&mut self) {
        self.whole_machine();
        self.set_descriptor(1, 0xF000, 0x9B, 0xFFFF, 0xFFFF_0000);
        self.set_instruction(0xFFF0);
    }

    /// The state of a processor after a start-up message: real mode at `vector` * 4096.
    pub fn start_up(&mut self, vector: u8) {
        self.whole_machine();
        self.set_descriptor(1, u16::from(vector) << 8, 0x9B, 0xFFFF, u64::from(vector) << 12);
        self.set_instruction(0);
    }
}
