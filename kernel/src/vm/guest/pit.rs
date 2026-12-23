//! The 8254 timer: three counters at 1.193182 MHz (ports 0x40 to 0x43) and the control port 0x61. Time comes in as
//! PIT ticks since the machine started; uses nothing of the kernel.

pub const HZ: u64 = 1_193_182;

#[derive(Default, Clone, Copy)]
struct Counter {
    mode: u8,
    /// 1: low byte, 2: high byte, 3: both.
    access: u8,
    reload: u16,
    /// The low byte of a two byte write has come.
    half: Option<u8>,
    high_next: bool,
    latch: Option<u16>,
    loaded: bool,
    start: u64,
    /// Periods already reported (channel 0).
    reported: u64,
}

impl Counter {
    fn period(&self) -> u64 {
        if self.reload == 0 { 65536 } else { u64::from(self.reload) }
    }

    fn periodic(&self) -> bool {
        self.mode == 2 || self.mode == 3
    }

    fn count(&self, now: u64) -> u16 {
        let elapsed = now.saturating_sub(self.start);
        if self.periodic() {
            (self.period() - elapsed % self.period()) as u16
        } else {
            (self.period() as u16).wrapping_sub(elapsed as u16)
        }
    }

    fn load(&mut self, reload: u16, now: u64) {
        (self.reload, self.loaded, self.start, self.reported) = (reload, true, now, 0);
    }
}

#[derive(Default)]
pub struct Pit {
    counters: [Counter; 3],
    control: u8,
}

impl Pit {
    pub fn write(&mut self, port: u16, value: u8, now: u64) {
        if port == 0x61 {
            // bit 0 gates channel 2: a rising edge starts it again
            if value & 1 != 0 && self.control & 1 == 0 {
                self.counters[2].start = now;
            }
            self.control = value & 3;
            return;
        }
        if port == 0x43 {
            let Some(c) = self.counters.get_mut(usize::from(value >> 6)) else {
                return; // read back command: not served
            };
            if value & 0x30 == 0 {
                c.latch = c.latch.or(Some(c.count(now)));
                return;
            }
            let mode = value >> 1 & 7;
            *c = Counter { access: value >> 4 & 3, mode: if mode > 5 { mode - 4 } else { mode }, ..Counter::default() };
            return;
        }
        let c = &mut self.counters[usize::from(port & 3).min(2)];
        match (c.access, c.half.take()) {
            (1, _) => c.load(value.into(), now),
            (2, _) => c.load(u16::from(value) << 8, now),
            (_, None) => c.half = Some(value),
            (_, Some(low)) => c.load(u16::from_le_bytes([low, value]), now),
        }
    }

    pub fn read(&mut self, port: u16, now: u64) -> u8 {
        if port == 0x61 {
            let c = &self.counters[2];
            let elapsed = now.saturating_sub(c.start);
            let out =
                c.loaded && if c.periodic() { elapsed % c.period() < c.period() / 2 } else { elapsed >= c.period() };
            // bit 4 toggles with the memory refresh, every 15 us
            return self.control | u8::from(out) << 5 | (now / 18 & 1) as u8 * 0x10;
        }
        if port == 0x43 {
            return 0xFF;
        }
        let c = &mut self.counters[usize::from(port & 3).min(2)];
        let value = c.latch.unwrap_or_else(|| c.count(now));
        let high = c.access == 2 || c.access == 3 && c.high_next;
        if c.access == 3 {
            c.high_next = !c.high_next;
        }
        if c.access != 3 || high {
            c.latch = None;
        }
        (if high { value >> 8 } else { value }) as u8
    }

    /// Has channel 0 reached its end since the last call? Missed periods count once.
    pub fn expired(&mut self, now: u64) -> bool {
        let c = &mut self.counters[0];
        if !c.loaded {
            return false;
        }
        let periods = now.saturating_sub(c.start) / c.period();
        let periods = if c.periodic() { periods } else { periods.min(1) };
        let fresh = periods > c.reported;
        c.reported = periods;
        fresh
    }

    /// PIT ticks until channel 0 reports again; `None`: it never will.
    pub fn until_next(&self, now: u64) -> Option<u64> {
        let c = &self.counters[0];
        if !c.loaded || !c.periodic() && c.reported > 0 {
            return None;
        }
        Some((c.start + (c.reported + 1) * c.period()).saturating_sub(now))
    }
}
