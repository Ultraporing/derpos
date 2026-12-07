//! The part of a HID report descriptor an absolute pointer needs (a USB tablet such as QEMU's `usb-tablet`, many
//! touch screens): where X, Y and the buttons sit in the report. The descriptor is device input: every size is
//! bounded and anything unexpected means "not such a pointer".

/// One axis: bit position, width and largest value.
#[derive(Clone, Copy)]
pub struct Axis {
    bit: u32,
    size: u32,
    max: u32,
}

#[derive(Clone, Copy)]
pub struct Layout {
    button: u32,
    /// How many of the first three buttons the report has.
    buttons: u32,
    x: Axis,
    y: Axis,
    /// Where the relative wheel byte starts, if there is one.
    wheel: Option<u32>,
}

const MAX_BITS: u32 = 64 * 8;

impl Layout {
    /// Position scaled to `0..=0xFFFF`, the first three buttons (bit 0 left, 1 right, 2 middle) and the wheel's steps; `None` if the report is too short.
    pub fn read(&self, report: &[u8]) -> Option<(u16, u16, u8, i8)> {
        let field = |bit: u32, size: u32| {
            (0..size).try_fold(0u32, |value, i| {
                let at = bit + i;
                let byte = *report.get((at / 8) as usize)?;
                Some(value | u32::from(byte >> (at % 8) & 1) << i)
            })
        };
        let scale = |a: Axis| Some((u64::from(field(a.bit, a.size)?.min(a.max)) * 0xFFFF / u64::from(a.max)) as u16);
        let wheel = self.wheel.and_then(|bit| field(bit, 8)).unwrap_or(0) as u8 as i8;
        Some((scale(self.x)?, scale(self.y)?, field(self.button, self.buttons)? as u8, wheel))
    }
}

/// Finds absolute X and Y and a button in a descriptor without report numbers.
pub fn absolute_pointer(descriptor: &[u8]) -> Option<Layout> {
    let (mut page, mut size, mut count, mut max, mut bit) = (0u32, 0u32, 0u32, 0u32, 0u32);
    let mut usages = [0u32; 8];
    let mut used = 0;
    let (mut button, mut x, mut y, mut wheel) = (None, None, None, None);
    let mut buttons = 0;
    let mut at = 0;
    while at < descriptor.len() {
        let prefix = descriptor[at];
        let length = [0, 1, 2, 4][usize::from(prefix & 3)];
        let data = descriptor.get(at + 1..at + 1 + length)?;
        let value = data.iter().rev().fold(0u32, |v, &b| v << 8 | u32::from(b));
        at += 1 + length;
        match prefix & 0xFC {
            0x04 => page = value,
            0x24 => max = value,
            0x74 => size = value,
            0x94 => count = value,
            0x84 => return None, // report numbers: not supported
            0x08 if used < usages.len() => {
                usages[used] = value;
                used += 1;
            }
            0x80 => {
                if size > 32 || count > MAX_BITS || bit + size * count > MAX_BITS {
                    return None;
                }
                // data (not constant), variable, absolute
                if value & 0x07 == 0x02 {
                    if page == 9 && button.is_none() {
                        button = Some(bit);
                        buttons = if size == 1 { count.min(3) } else { 1 };
                    }
                    for (n, &usage) in usages.iter().take(used.min(count as usize)).enumerate() {
                        let axis = Axis { bit: bit + size * n as u32, size, max };
                        match (page, usage) {
                            (1, 0x30) if max > 0 => x = Some(axis),
                            (1, 0x31) if max > 0 => y = Some(axis),
                            _ => {}
                        }
                    }
                }
                // data, variable, relative: the wheel
                if value & 0x07 == 0x06 && page == 1 && size == 8 {
                    let at = usages.iter().take(used.min(count as usize)).position(|&u| u == 0x38);
                    wheel = wheel.or(at.map(|n| bit + 8 * n as u32));
                }
                bit += size * count;
                used = 0;
            }
            // outputs, features and collections end the list of usages too
            0x90 | 0xB0 | 0xA0 => used = 0,
            _ => {}
        }
    }
    Some(Layout { button: button?, buttons, x: x?, y: y?, wheel })
}

/// The report of QEMU's tablet: three buttons, X and Y of 15 bits in 16, a relative wheel.
pub fn selftest() -> bool {
    const TABLET: &[u8] = &[
        0x05, 0x01, 0x09, 0x02, 0xA1, 0x01, 0x09, 0x01, 0xA1, 0x00, 0x05, 0x09, 0x19, 0x01, 0x29, 0x03, 0x15, 0x00,
        0x25, 0x01, 0x95, 0x03, 0x75, 0x01, 0x81, 0x02, 0x95, 0x01, 0x75, 0x05, 0x81, 0x01, 0x05, 0x01, 0x09, 0x30,
        0x09, 0x31, 0x15, 0x00, 0x26, 0xFF, 0x7F, 0x75, 0x10, 0x95, 0x02, 0x81, 0x02, 0x05, 0x01, 0x09, 0x38, 0x15,
        0x81, 0x25, 0x7F, 0x75, 0x08, 0x95, 0x01, 0x81, 0x06, 0xC0, 0xC0,
    ];
    let Some(layout) = absolute_pointer(TABLET) else { return false };
    layout.read(&[1, 0xFF, 0x7F, 0, 0, 0xFF]) == Some((0xFFFF, 0, 1, -1))
        && layout.read(&[0, 0, 0]).is_none()
        && absolute_pointer(&TABLET[..TABLET.len() - 20]).is_none()
        && absolute_pointer(&[0x26, 0xFF]).is_none()
        && absolute_pointer(&[0x76, 0xFF, 0xFF, 0x96, 0xFF, 0xFF, 0x81, 0x02]).is_none()
}
