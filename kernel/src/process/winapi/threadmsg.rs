//! Messages posted to a thread (`PostThreadMessage`, `CALLBACK_THREAD` of wave output). `GetMessage` and
//! `PeekMessage` of that thread give them, with no window, before those of the windows. The queue has its own lock:
//! `GetMessage` runs without the process lock.

use super::*;
use crate::sync::Lock;
use alloc::collections::VecDeque;

/// Messages that may wait in all; more are refused, as Windows does with a full queue.
const WAITING: usize = 1024;
const INVALID_THREAD_ID: u32 = 1444;
const NOT_ENOUGH_QUOTA: u32 = 1816;

#[derive(Default)]
pub(super) struct Queue(Lock<VecDeque<(u32, u32, u64, u64)>>);

impl Queue {
    /// The next message of thread `tid` (message, wparam, lparam), taken off the queue.
    pub fn take(&self, tid: u32) -> Option<(u32, u64, u64)> {
        let mut queue = self.0.lock();
        let at = queue.iter().position(|m| m.0 == tid)?;
        queue.remove(at).map(|(_, message, wparam, lparam)| (message, wparam, lparam))
    }
}

impl Process {
    /// `id` as a thread of this program.
    pub(super) fn thread_of_program(&self, id: u64) -> Option<u32> {
        let id = u32::try_from(id).ok()?;
        self.own.targets.ids().contains(&id).then_some(id)
    }

    /// False if the queue is full.
    pub(super) fn post_thread_message(&mut self, tid: u32, message: u32, wparam: u64, lparam: u64) -> bool {
        let live = self.own.targets.ids();
        let mut queue = self.winx.thread_messages.0.lock();
        if queue.len() >= WAITING {
            // what ended threads never read makes room
            queue.retain(|m| live.contains(&m.0));
        }
        if queue.len() >= WAITING {
            return false;
        }
        queue.push_back((tid, message, wparam, lparam));
        drop(queue);
        crate::task::wake(crate::task::message_key(self.id as u32));
        true
    }
}

pub(super) fn call(p: &mut Process, _rsp: u64, name: &str, a: [u64; 4]) -> Done {
    if !matches!(name, "PostThreadMessageW" | "PostThreadMessageA") {
        return Done::Next;
    }
    // a thread of another program gets nothing: programs share no message queues here
    let error = match p.thread_of_program(a[0] & 0xFFFF_FFFF) {
        Some(tid) if p.post_thread_message(tid, a[1] as u32, a[2], a[3]) => return Done::Return(1),
        Some(_) => NOT_ENOUGH_QUOTA,
        None => INVALID_THREAD_ID,
    };
    p.set_error(error);
    Done::Return(0)
}
