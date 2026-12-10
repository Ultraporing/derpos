//! The part of a HID report descriptor a pointer needs: where buttons, X, Y and the wheel sit in the report, for
//! mice (relative, any width, with report numbers) and tablets or touch screens (absolute). The descriptor is device
//! input: every size is bounded and anything unexpected means "not such a pointer".

/// One value: bit position, width, largest value (absolute axes) and whether it has a sign.
#[derive(Clone, Copy, Default)]
struct Field {
    bit: u32,
    size: u32,
    max: u32,
    signed: bool,
}

#[derive(Clone, Copy)]
pub struct Layout {
    /// The number in the first byte of the report, if the device numbers its reports.
    id: Option<u8>,
    button: u32,
    /// How many of the first three buttons the report has.
    buttons: u32,
    x: Field,
    y: Field,
    wheel: Option<Field>,
    /// X and Y are movements, not positions.
    pub relative: bool,
}

/// What one report says. For a tablet X and Y are positions scaled to `0..=0xFFFF`, for a mouse movements.
#[derive(PartialEq, Debug)]
pub struct Report {
    pub x: i32,
    pub y: i32,
    /// Bit 0 left, 1 right, 2 middle.
    pub buttons: u8,
    pub wheel: i32,
}

const MAX_BITS: u32 = 64 * 8;

impl Layout {
    /// `None`: another report of the device, or one that is too short.
    pub fn read(&self, report: &[u8]) -> Option<Report> {
        let report = match self.id {
            Some(id) => report.split_first().filter(|(first, _)| **first == id)?.1,
            None => report,
        };
        let raw = |bit: u32, size: u32| {
            (0..size).try_fold(0u32, |value, i| {
                let at = bit + i;
                let byte = *report.get((at / 8) as usize)?;
                Some(value | u32::from(byte >> (at % 8) & 1) << i)
            })
        };
        let value = |f: Field| {
            let v = raw(f.bit, f.size)?;
            let spare = 32 - f.size;
            Some(if f.signed { ((v << spare) as i32) >> spare } else { v as i32 })
        };
        let axis = |f: Field| {
            if self.relative {
                value(f)
            } else {
                Some((u64::from(raw(f.bit, f.size)?.min(f.max)) * 0xFFFF / u64::from(f.max)) as i32)
            }
        };
        Some(Report {
            x: axis(self.x)?,
            y: axis(self.y)?,
            buttons: raw(self.button, self.buttons)? as u8,
            wheel: self.wheel.and_then(value).unwrap_or(0),
        })
    }
}

/// What was found for one report number.
#[derive(Clone, Copy, Default)]
struct Found {
    id: u8,
    bits: u32,
    button: Option<(u32, u32)>,
    x: Option<(Field, bool)>,
    y: Option<(Field, bool)>,
    wheel: Option<Field>,
}

/// Finds X, Y and a button: the first report of the device that has all three.
pub fn pointer(descriptor: &[u8]) -> Option<Layout> {
    let (mut page, mut size, mut count, mut min, mut max) = (0u32, 0u32, 0u32, 0i32, 0u32);
    let mut usages = [0u32; 16];
    let (mut used, mut first_usage) = (0, None);
    let mut reports = [Found::default(); 8];
    let (mut current, mut known, mut numbered) = (0, 1, false);
    let mut at = 0;
    while at < descriptor.len() {
        let prefix = descriptor[at];
        let length = [0, 1, 2, 4][usize::from(prefix & 3)];
        let data = descriptor.get(at + 1..at + 1 + length)?;
        let value = data.iter().rev().fold(0u32, |v, &b| v << 8 | u32::from(b));
        let signed = match length {
            1 => i32::from(value as u8 as i8),
            2 => i32::from(value as u16 as i16),
            _ => value as i32,
        };
        at += 1 + length;
        match prefix & 0xFC {
            0x04 => page = value,
            0x14 => min = signed,
            0x24 => max = value,
            0x74 => size = value,
            0x94 => count = value,
            0x84 => {
                let id = u8::try_from(value).ok().filter(|&id| id != 0)?;
                if !numbered {
                    (numbered, reports[0].id) = (true, id);
                }
                current = match reports[..known].iter().position(|r| r.id == id) {
                    Some(n) => n,
                    None => {
                        reports.get_mut(known)?.id = id;
                        known += 1;
                        known - 1
                    }
                };
            }
            // push and pop of the global items: not supported
            0xA4 | 0xB4 => return None,
            0x08 if used < usages.len() => {
                usages[used] = value;
                used += 1;
            }
            0x18 => first_usage = Some(value),
            0x80 => {
                let report = &mut reports[current];
                if size > 32 || count > MAX_BITS || report.bits + size * count > MAX_BITS {
                    return None;
                }
                // data (not constant) and variable
                if value & 0x03 == 0x02 && size > 0 {
                    let relative = value & 0x04 != 0;
                    if page == 9 && report.button.is_none() && first_usage.is_none_or(|u| u == 1) {
                        report.button = Some((report.bits, if size == 1 { count.min(3) } else { 1 }));
                    }
                    for n in 0..count.min(used as u32) {
                        let field = Field { bit: report.bits + size * n, size, max, signed: min < 0 };
                        match (page, usages[n as usize]) {
                            (1, 0x30) if relative || max > 0 => report.x = report.x.or(Some((field, relative))),
                            (1, 0x31) if relative || max > 0 => report.y = report.y.or(Some((field, relative))),
                            (1, 0x38) if relative => report.wheel = report.wheel.or(Some(field)),
                            _ => {}
                        }
                    }
                }
                report.bits += size * count;
                (used, first_usage) = (0, None);
            }
            // outputs, features and collections end the list of usages too
            0x90 | 0xB0 | 0xA0 => (used, first_usage) = (0, None),
            _ => {}
        }
    }
    reports[..known].iter().find_map(|r| {
        let (button, buttons) = r.button?;
        let ((x, relative), (y, also)) = (r.x?, r.y?);
        let id = numbered.then_some(r.id);
        (relative == also).then_some(Layout { id, button, buttons, x, y, wheel: r.wheel, relative })
    })
}

/// QEMU's tablet (absolute), and a mouse as gaming mice are built: numbered reports, 16 bit movements.
pub fn selftest() -> bool {
    const TABLET: &[u8] = &[
        0x05, 0x01, 0x09, 0x02, 0xA1, 0x01, 0x09, 0x01, 0xA1, 0x00, 0x05, 0x09, 0x19, 0x01, 0x29, 0x03, 0x15, 0x00,
        0x25, 0x01, 0x95, 0x03, 0x75, 0x01, 0x81, 0x02, 0x95, 0x01, 0x75, 0x05, 0x81, 0x01, 0x05, 0x01, 0x09, 0x30,
        0x09, 0x31, 0x15, 0x00, 0x26, 0xFF, 0x7F, 0x75, 0x10, 0x95, 0x02, 0x81, 0x02, 0x05, 0x01, 0x09, 0x38, 0x15,
        0x81, 0x25, 0x7F, 0x75, 0x08, 0x95, 0x01, 0x81, 0x06, 0xC0, 0xC0,
    ];
    const MOUSE: &[u8] = &[
        0x05, 0x01, 0x09, 0x02, 0xA1, 0x01, 0x85, 0x02, 0x05, 0x09, 0x19, 0x01, 0x29, 0x05, 0x15, 0x00, 0x25, 0x01,
        0x95, 0x05, 0x75, 0x01, 0x81, 0x02, 0x95, 0x01, 0x75, 0x03, 0x81, 0x01, 0x05, 0x01, 0x09, 0x30, 0x09, 0x31,
        0x16, 0x01, 0x80, 0x26, 0xFF, 0x7F, 0x75, 0x10, 0x95, 0x02, 0x81, 0x06, 0x09, 0x38, 0x15, 0x81, 0x25, 0x7F,
        0x75, 0x08, 0x95, 0x01, 0x81, 0x06, 0xC0,
    ];
    let (Some(tablet), Some(mouse)) = (pointer(TABLET), pointer(MOUSE)) else { return false };
    !tablet.relative
        && tablet.read(&[1, 0xFF, 0x7F, 0, 0, 0xFF]) == Some(Report { x: 0xFFFF, y: 0, buttons: 1, wheel: -1 })
        && tablet.read(&[0, 0, 0]).is_none()
        && mouse.relative
        && mouse.read(&[2, 4, 0x2C, 0x01, 0xFF, 0xFF, 1]) == Some(Report { x: 300, y: -1, buttons: 4, wheel: 1 })
        && mouse.read(&[1, 4, 0, 0, 0, 0, 0]).is_none()
        && pointer(&TABLET[..TABLET.len() - 20]).is_none()
        && pointer(&[0x26, 0xFF]).is_none()
        && pointer(&[0x76, 0xFF, 0xFF, 0x96, 0xFF, 0xFF, 0x81, 0x02]).is_none()
}
