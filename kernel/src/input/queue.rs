//! A bounded queue of events. When it is full the oldest event is dropped and counted: input that
//! nobody reads (or a flood from a hostile device) can never grow memory.

use super::event::Event;
use alloc::collections::VecDeque;

/// Events a queue holds.
pub const CAPACITY: usize = 256;

pub struct Queue {
    events: VecDeque<Event>,
    dropped: u64,
    flushed: u64,
}

impl Queue {
    pub const fn new() -> Queue {
        Queue { events: VecDeque::new(), dropped: 0, flushed: 0 }
    }

    /// Adds an event. Returns true if the oldest one had to be dropped for it.
    pub fn push(&mut self, event: Event) -> bool {
        // pointer movement that follows pointer movement with the same buttons is one movement
        if let (Event::Mouse(new), Some(Event::Mouse(last))) = (&event, self.events.back_mut())
            && last.buttons == new.buttons
        {
            last.absolute = new.absolute.or(last.absolute);
            last.dx = last.dx.saturating_add(new.dx);
            last.dy = last.dy.saturating_add(new.dy);
            last.wheel = last.wheel.saturating_add(new.wheel);
            return false;
        }
        let full = self.events.len() >= CAPACITY;
        if full {
            self.events.pop_front();
            self.dropped += 1;
        }
        self.events.push_back(event);
        full
    }

    pub fn pop(&mut self) -> Option<Event> {
        self.events.pop_front()
    }

    /// Throws away what waits, as a terminal does at an interrupt.
    pub fn flush(&mut self) {
        self.events.clear();
        self.flushed += 1;
    }

    pub fn flushed(&self) -> u64 {
        self.flushed
    }

    pub fn len(&self) -> usize {
        self.events.len()
    }

    pub fn dropped(&self) -> u64 {
        self.dropped
    }
}
