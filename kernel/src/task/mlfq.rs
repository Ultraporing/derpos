//! Multilevel feedback queue: which of the ready threads runs next.
//!
//! A thread starts at the top level. Running through its allotment of ticks moves it one level down, so threads that
//! compute sink and threads that mostly wait (input, the desktop, a program waiting for messages) stay on top and run
//! as soon as they are woken. Once a second everybody is lifted back up, so nothing starves.

/// Ticks a thread may use on a level before it moves down; the last level keeps it.
pub const LEVELS: usize = ALLOTMENT.len();
const ALLOTMENT: [u8; 3] = [2, 8, u8::MAX];
/// Ticks between two lifts.
pub const BOOST_TICKS: u64 = 100;

#[derive(Clone, Copy, Default)]
pub struct Priority {
    level: u8,
    used: u8,
}

impl Priority {
    /// Lower runs first.
    pub fn level(self) -> u8 {
        self.level
    }

    /// The thread was running when the timer ticked.
    pub fn charge(&mut self) {
        self.used = self.used.saturating_add(1);
        if self.used >= ALLOTMENT[self.level as usize] && (self.level as usize) < LEVELS - 1 {
            *self = Priority { level: self.level + 1, used: 0 };
        }
    }

    pub fn lift(&mut self) {
        *self = Priority::default();
    }
}
