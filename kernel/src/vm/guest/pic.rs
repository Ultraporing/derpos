//! The two 8259A interrupt controllers of a PC, as far as Linux without APIC uses them. Uses nothing of the kernel.

#[derive(Default)]
struct Chip {
    request: u8,
    service: u8,
    mask: u8,
    base: u8,
    /// Which initialisation word comes next (0: none).
    step: u8,
    needs4: bool,
    auto_end: bool,
    read_service: bool,
}

impl Chip {
    fn command(&mut self, value: u8) {
        if value & 0x10 != 0 {
            // ICW1
            *self = Chip { step: 2, needs4: value & 1 != 0, ..Chip::default() };
        } else if value & 0x08 != 0 {
            // OCW3
            if value & 2 != 0 {
                self.read_service = value & 1 != 0;
            }
        } else if value & 0x20 != 0 {
            // end of interrupt: the given one, or the one of the highest priority
            if value & 0x40 != 0 {
                self.service &= !(1 << (value & 7));
            } else {
                self.service &= self.service.wrapping_sub(1);
            }
        }
    }

    fn data(&mut self, value: u8) {
        match self.step {
            2 => (self.base, self.step) = (value & 0xF8, 3),
            3 => self.step = if self.needs4 { 4 } else { 0 },
            4 => (self.auto_end, self.step) = (value & 2 != 0, 0),
            _ => self.mask = value,
        }
    }

    /// The line that may interrupt now: unmasked, and above every one in service.
    fn pending(&self, request: u8) -> Option<u8> {
        let ready = request & !self.mask;
        let line = ready.trailing_zeros() as u8;
        (ready != 0 && u32::from(line) < self.service.trailing_zeros()).then_some(line)
    }

    fn take(&mut self, line: u8) -> u8 {
        self.request &= !(1 << line);
        if !self.auto_end {
            self.service |= 1 << line;
        }
        self.base + line
    }
}

/// Master at ports 0x20/0x21, slave (lines 8 to 15, on the master's line 2) at 0xA0/0xA1.
#[derive(Default)]
pub struct Pic {
    chips: [Chip; 2],
}

impl Pic {
    /// Reset state: everything masked until the guest sets the controllers up.
    pub fn new() -> Pic {
        let mut pic = Pic::default();
        pic.chips.iter_mut().for_each(|c| c.mask = 0xFF);
        pic
    }

    pub fn raise(&mut self, irq: u8) {
        self.chips[usize::from(irq >> 3 & 1)].request |= 1 << (irq & 7);
    }

    /// A line went low before it was taken.
    pub fn lower(&mut self, irq: u8) {
        self.chips[usize::from(irq >> 3 & 1)].request &= !(1 << (irq & 7));
    }

    fn master_requests(&self) -> u8 {
        let cascade = self.chips[1].pending(self.chips[1].request).is_some();
        self.chips[0].request | u8::from(cascade) << 2
    }

    pub fn pending(&self) -> bool {
        self.chips[0].pending(self.master_requests()).is_some()
    }

    /// The processor takes the interrupt: its vector.
    pub fn take(&mut self) -> Option<u8> {
        let line = self.chips[0].pending(self.master_requests())?;
        if line == 2
            && let Some(slave) = self.chips[1].pending(self.chips[1].request)
        {
            self.chips[0].take(2);
            return Some(self.chips[1].take(slave));
        }
        Some(self.chips[0].take(line))
    }

    pub fn write(&mut self, port: u16, value: u8) {
        let chip = &mut self.chips[usize::from(port >= 0xA0)];
        if port & 1 == 0 { chip.command(value) } else { chip.data(value) }
    }

    pub fn read(&self, port: u16) -> u8 {
        let chip = &self.chips[usize::from(port >= 0xA0)];
        match port & 1 {
            0 if chip.read_service => chip.service,
            0 => chip.request,
            _ => chip.mask,
        }
    }
}
