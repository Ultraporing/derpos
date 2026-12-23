//! The guest's frame buffer: plain memory at the top of its RAM, described to Linux by the boot parameters (which
//! makes it a "simple-framebuffer"). The host only reads it. Uses nothing of the kernel, so `derptool` tests it.

/// A picture of 32 bit pixels, 0x00RRGGBB, without gaps between the lines.
#[derive(Clone, Copy)]
pub struct Screen {
    pub width: u16,
    pub height: u16,
}

impl Screen {
    pub fn bytes(self) -> usize {
        usize::from(self.width) * usize::from(self.height) * 4
    }

    /// Where the picture starts in `ram` bytes of guest memory; `None` if it does not fit.
    pub fn base(self, ram: usize) -> Option<usize> {
        ram.checked_sub(self.bytes()).map(|at| at & !0xF_FFFF).filter(|_| self.bytes() > 0)
    }

    /// Fills the `screen_info` at the start of the boot parameters.
    pub fn describe(self, zero_page: &mut [u8], base: u32) {
        let mut put = |at: usize, value: &[u8]| zero_page[at..at + value.len()].copy_from_slice(value);
        put(0x0F, &[0x23]); // a linear VESA frame buffer
        put(0x12, &self.width.to_le_bytes());
        put(0x14, &self.height.to_le_bytes());
        put(0x16, &32u16.to_le_bytes());
        put(0x18, &base.to_le_bytes());
        put(0x1C, &(self.bytes().div_ceil(1 << 16) as u32).to_le_bytes()); // in 64 KiB
        put(0x24, &(self.width * 4).to_le_bytes());
        put(0x26, &[8, 16, 8, 8, 8, 0, 8, 24]); // red, green, blue, spare: size and position
    }
}
