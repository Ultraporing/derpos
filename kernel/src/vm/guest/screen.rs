//! The guest's frame buffer: plain memory inside its RAM. For a Linux kernel it lies at the top and the boot
//! parameters describe it (which makes it a "simple-framebuffer"); firmware chooses the place itself and says so
//! through `fw_cfg` (QEMU's ramfb). The host only reads it, and only inside the RAM. Uses nothing of the kernel, so
//! `derptool` tests it.

/// A picture of 32 bit pixels, 0x00RRGGBB.
#[derive(Clone, Copy)]
pub struct Screen {
    pub width: u16,
    pub height: u16,
}

/// Where a picture lies in the guest's RAM.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame {
    pub at: usize,
    pub width: usize,
    pub height: usize,
    /// Bytes from one line to the next.
    pub stride: usize,
}

impl Frame {
    pub fn bytes(self) -> usize {
        self.stride * self.height
    }
}

/// Size of the ramfb configuration: address, format, flags, width, height, stride, all big endian.
pub const RAMFB_CONFIG: usize = 28;
/// The pixel formats of the configuration (DRM codes): XR24 and AR24, both 0x00RRGGBB in memory.
const FORMATS: [u32; 2] = [0x3432_5258, 0x3432_5241];
const WIDTHS: core::ops::RangeInclusive<usize> = 320..=1920;
const HEIGHTS: core::ops::RangeInclusive<usize> = 200..=1200;

/// The picture the guest describes, if it is one of a sane size that lies wholly in `ram` bytes of memory.
pub fn ramfb(config: &[u8], ram: usize) -> Option<Frame> {
    let config: &[u8; RAMFB_CONFIG] = config.try_into().ok()?;
    let word = |at: usize| u32::from_be_bytes([config[at], config[at + 1], config[at + 2], config[at + 3]]);
    let at = usize::try_from(u64::from(word(0)) << 32 | u64::from(word(4))).ok()?;
    let (width, height) = (word(16) as usize, word(20) as usize);
    let stride = word(24) as usize;
    let sane = FORMATS.contains(&word(8))
        && WIDTHS.contains(&width)
        && HEIGHTS.contains(&height)
        && (width * 4..=*WIDTHS.end() * 4).contains(&stride)
        && stride % 4 == 0;
    let frame = Frame { at, width, height, stride };
    (sane && at != 0 && at.checked_add(frame.bytes()).is_some_and(|end| end <= ram)).then_some(frame)
}

impl Screen {
    pub fn bytes(self) -> usize {
        usize::from(self.width) * usize::from(self.height) * 4
    }

    /// Where the picture starts in `ram` bytes of guest memory; `None` if it does not fit.
    pub fn base(self, ram: usize) -> Option<usize> {
        ram.checked_sub(self.bytes()).map(|at| at & !0xF_FFFF).filter(|_| self.bytes() > 0)
    }

    /// The picture at the top of `ram` bytes of guest memory.
    pub fn frame(self, ram: usize) -> Option<Frame> {
        let (width, height) = (usize::from(self.width), usize::from(self.height));
        Some(Frame { at: self.base(ram)?, width, height, stride: width * 4 })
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
