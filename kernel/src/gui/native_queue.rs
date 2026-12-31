//! What a program's message loop gets next from its windows: events, then timers that are due, then paint requests.

use super::native::{Event, Native, TABLE, WM_PAINT, WM_TIMER};

/// The next message for a program; it is taken off. Returns the window and the message. As on Windows, a thread gets
/// the messages of the windows it made.
pub fn next_message(owner: u32, filter: Option<u32>, now: u64) -> Option<(u32, Event)> {
    message(owner, filter, now, true)
}

/// The same message, which stays where it is (`PM_NOREMOVE`).
pub fn first_message(owner: u32, filter: Option<u32>, now: u64) -> Option<(u32, Event)> {
    message(owner, filter, now, false)
}

fn message(owner: u32, filter: Option<u32>, now: u64, remove: bool) -> Option<(u32, Event)> {
    let thread = crate::task::current_tid();
    let mut table = TABLE.lock();
    let mine = |w: &Native| {
        w.owner == owner && w.thread == thread && !w.closed && !w.system && filter.is_none_or(|f| f == w.id)
    };
    for w in table.iter_mut().filter(|w| mine(w)) {
        let event = match remove {
            true => w.events.pop_front(),
            false => w.events.front().map(|e| Event { ..*e }),
        };
        if let Some(event) = event {
            return Some((w.id, event));
        }
    }
    for w in table.iter_mut().filter(|w| mine(w)) {
        for timer in w.timers.iter_mut() {
            if now >= timer.2 {
                if remove {
                    timer.2 = now + timer.1;
                }
                return Some((w.id, Event::new(WM_TIMER, timer.0, timer.3)));
            }
        }
    }
    for w in table.iter_mut().filter(|w| mine(w)) {
        if w.paint {
            return Some((w.id, Event::new(WM_PAINT, 0, 0)));
        }
    }
    None
}
