//! The local APIC of the one processor, in its memory mapped form (xAPIC): interrupt priorities, the timer and
//! interrupts to itself. Time comes in as ticks of `HZ`. Uses nothing of the kernel, so `derptool` tests it.

/// The rate the timer counts at (before its divider).
pub const HZ: u64 = 100_000_000;
pub const BASE: u64 = 0xFEE0_0000;
const MASKED: u32 = 1 << 16;
/// Entries of the local vector table: timer, thermal, performance, LINT0, LINT1, error.
const LVT: [u16; 6] = [0x320, 0x330, 0x340, 0x350, 0x360, 0x370];
const TIMER: usize = 0;
const LINT0: usize = 3;

/// 256 bits, one per vector.
#[derive(Default, Clone, Copy)]
struct Vectors([u32; 8]);

impl Vectors {
    fn set(&mut self, vector: u8, on: bool) {
        let (word, bit) = (usize::from(vector >> 5), 1 << (vector & 31));
        self.0[word] = if on { self.0[word] | bit } else { self.0[word] & !bit };
    }

    fn get(&self, vector: u8) -> bool {
        self.0[usize::from(vector >> 5)] >> (vector & 31) & 1 != 0
    }

    fn highest(&self) -> Option<u8> {
        (0..8).rev().find(|&i| self.0[i] != 0).map(|i| (i as u32 * 32 + 31 - self.0[i].leading_zeros()) as u8)
    }
}

pub struct Apic {
    /// The enable bit of the APIC base register.
    pub enabled: bool,
    /// The task priority.
    pub tpr: u8,
    spurious: u32,
    logical: u32,
    format: u32,
    command: [u32; 2],
    local: [u32; 6],
    request: Vectors,
    service: Vectors,
    level: Vectors,
    initial: u32,
    divide: u32,
    start: u64,
    /// Periods of the timer already reported.
    reported: u64,
    /// A one shot timer that had run out when the divider or the mode changed: it stays stopped.
    expired: bool,
}

impl Default for Apic {
    /// The state after reset, with LINT0 wired to the old interrupt controllers as firmware leaves it.
    fn default() -> Apic {
        let mut local = [MASKED; 6];
        local[LINT0] = 0x700; // ExtINT
        Apic {
            enabled: true,
            tpr: 0,
            spurious: 0xFF,
            logical: 0,
            format: u32::MAX,
            command: [0; 2],
            local,
            request: Vectors::default(),
            service: Vectors::default(),
            level: Vectors::default(),
            initial: 0,
            divide: 0,
            start: 0,
            reported: 0,
            expired: false,
        }
    }
}

impl Apic {
    fn on(&self) -> bool {
        self.enabled && self.spurious & 0x100 != 0
    }

    /// Do interrupts of the two 8259A reach the processor?
    pub fn external(&self) -> bool {
        !self.on() || self.local[LINT0] & (MASKED | 0x700) == 0x700
    }

    /// Does a message to `destination` (physical or logical) reach this processor?
    pub fn addressed(&self, destination: u8, logical: bool) -> bool {
        if !logical {
            return destination == 0 || destination == 0xFF;
        }
        let id = (self.logical >> 24) as u8;
        if self.format >> 28 == 0xF { destination & id != 0 } else { destination == 0xFF || destination == id }
    }

    /// An interrupt arrives; false: it is not accepted.
    pub fn deliver(&mut self, vector: u8, level: bool) -> bool {
        let accepted = self.on() && vector >= 16;
        if accepted {
            self.request.set(vector, true);
            self.level.set(vector, level);
        }
        accepted
    }

    fn processor_priority(&self) -> u8 {
        let service = self.service.highest().unwrap_or(0);
        if self.tpr >> 4 >= service >> 4 { self.tpr } else { service & 0xF0 }
    }

    /// The vector that may interrupt now.
    pub fn pending(&self) -> Option<u8> {
        let vector = self.request.highest().filter(|_| self.on())?;
        (vector >> 4 > self.processor_priority() >> 4).then_some(vector)
    }

    /// The priority class of a request that only the task priority holds back.
    pub fn held_class(&self) -> Option<u8> {
        let class = self.request.highest().filter(|_| self.on())? >> 4;
        let service = self.service.highest().unwrap_or(0) >> 4;
        (class > service && class <= self.tpr >> 4).then_some(class)
    }

    /// The processor takes the interrupt `pending` named.
    pub fn accept(&mut self) -> Option<u8> {
        let vector = self.pending()?;
        self.request.set(vector, false);
        self.service.set(vector, true);
        Some(vector)
    }

    fn divider(&self) -> u64 {
        // bits 0, 1 and 3: 2, 4, 8, 16, 32, 64, 128, 1
        let code = self.divide & 3 | self.divide >> 1 & 4;
        1 << ((code + 1) & 7)
    }

    fn periodic(&self) -> bool {
        self.local[TIMER] >> 17 & 3 == 1
    }

    /// Timer counts since the start.
    fn counted(&self, now: u64) -> u64 {
        // `start` may lie before the machine's time began (`rebase`)
        now.wrapping_sub(self.start) / self.divider()
    }

    fn current(&self, now: u64) -> u32 {
        if self.initial == 0 || self.expired {
            return 0;
        }
        let (counted, initial) = (self.counted(now), u64::from(self.initial));
        if self.periodic() { (initial - counted % initial) as u32 } else { initial.saturating_sub(counted) as u32 }
    }

    /// Raises the timer interrupt if the timer has run out; missed periods count once.
    pub fn tick(&mut self, now: u64) {
        if self.initial == 0 || self.expired {
            return;
        }
        let periods = self.counted(now) / u64::from(self.initial);
        let periods = if self.periodic() { periods } else { periods.min(1) };
        if periods > self.reported {
            self.reported = periods;
            if self.local[TIMER] & MASKED == 0 {
                self.deliver(self.local[TIMER] as u8, false);
            }
        }
    }

    /// Ticks until the timer interrupts again; `None`: it never will.
    pub fn until_next(&self, now: u64) -> Option<u64> {
        if self.initial == 0 || self.expired || self.local[TIMER] & MASKED != 0 || !self.periodic() && self.reported > 0
        {
            return None;
        }
        let end = (self.reported + 1).saturating_mul(u64::from(self.initial)).saturating_mul(self.divider());
        Some(end.saturating_sub(now.wrapping_sub(self.start)))
    }

    /// Changes how the timer counts (divider or mode) and keeps the count it has reached.
    fn rebase(&mut self, now: u64, change: impl FnOnce(&mut Apic)) {
        self.tick(now);
        let left = self.current(now);
        change(self);
        if self.initial != 0 {
            self.expired |= left == 0;
            let done = u64::from(self.initial - left);
            self.start = now.wrapping_sub(done * self.divider());
            self.reported = 0;
        }
    }

    /// A 32 bit register at `offset` of the page.
    pub fn read(&mut self, offset: u16, now: u64) -> u32 {
        let bank = |v: &Vectors| v.0[usize::from(offset >> 4 & 7)];
        match offset {
            0x30 => 0x0005_0014, // version, six local vector entries
            0x80 => self.tpr.into(),
            0xA0 => self.processor_priority().into(),
            0xD0 => self.logical,
            0xE0 => self.format,
            0xF0 => self.spurious,
            o if o & 0xF != 0 => 0,
            0x100..=0x170 => bank(&self.service),
            0x180..=0x1F0 => bank(&self.level),
            0x200..=0x270 => bank(&self.request),
            0x300 => self.command[0],
            0x310 => self.command[1],
            0x380 => self.initial,
            0x390 => self.current(now),
            0x3E0 => self.divide,
            _ => LVT.iter().position(|&o| o == offset).map_or(0, |i| self.local[i]),
        }
    }

    /// Writes a register; returns the vector of a level triggered interrupt whose end the guest signalled.
    pub fn write(&mut self, offset: u16, value: u32, now: u64) -> Option<u8> {
        match offset {
            0x80 => self.tpr = value as u8,
            0xB0 => {
                let vector = self.service.highest()?;
                self.service.set(vector, false);
                return self.level.get(vector).then_some(vector);
            }
            0xD0 => self.logical = value & 0xFF00_0000,
            0xE0 => self.format = value | 0x0FFF_FFFF,
            0xF0 => {
                self.spurious = value & 0x3FF;
                if value & 0x100 == 0 {
                    self.local.iter_mut().for_each(|e| *e |= MASKED);
                }
            }
            0x300 => {
                self.command[0] = value & !0x1000; // delivery status: sent
                let logical = value & 1 << 11 != 0;
                let me = match value >> 18 & 3 {
                    0 => self.addressed((self.command[1] >> 24) as u8, logical),
                    1 | 2 => true,
                    _ => false,
                };
                // fixed and lowest priority; there is no other processor to start or reset
                if me && value >> 8 & 7 <= 1 {
                    self.deliver(value as u8, false);
                }
            }
            0x310 => self.command[1] = value,
            0x380 => (self.initial, self.start, self.reported, self.expired) = (value, now, 0, false),
            0x3E0 => self.rebase(now, |a| a.divide = value & 0xB),
            _ => {
                if let Some(i) = LVT.iter().position(|&o| o == offset) {
                    let forced = if self.on() { 0 } else { MASKED };
                    let value = value & 0x0007_A7FF | forced;
                    if i == TIMER {
                        self.rebase(now, |a| a.local[TIMER] = value);
                    } else {
                        self.local[i] = value;
                    }
                }
            }
        }
        None
    }
}
