//! The buffers of one wave output device, in the order they are played, with the loops of `WHDR_BEGINLOOP` and
//! `WHDR_ENDLOOP`. A loop's buffers stay in the queue until its last pass is pushed; only then are they done. All
//! of this is bookkeeping in kernel memory: what the headers say is copied when a buffer is written.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

#[derive(Clone, Copy, Default)]
pub(super) struct Buffer {
    pub header: u64,
    pub data: u64,
    pub length: usize,
    /// Bytes of it already pushed, in the current pass.
    pub at: usize,
    /// The device's count of pushed frames at its last one; meaningful once it is all pushed.
    pub end: u64,
    pub begins_loop: bool,
    pub ends_loop: bool,
    /// How often the loop that begins here is played.
    pub loops: u32,
}

#[derive(Default)]
pub(super) struct Queue {
    /// Not yet pushed completely; during a loop, all of its buffers.
    waiting: VecDeque<Buffer>,
    /// All samples pushed, not yet all played.
    draining: VecDeque<Buffer>,
    /// The buffer of `waiting` being pushed; not the first one only during a loop.
    current: usize,
    /// Passes left of the running loop, this one included.
    passes: Option<u32>,
    /// This pass pushed something: a loop without a sample is not repeated, which would never end.
    heard: bool,
}

impl Queue {
    pub fn is_empty(&self) -> bool {
        self.waiting.is_empty() && self.draining.is_empty()
    }

    pub fn len(&self) -> usize {
        self.waiting.len() + self.draining.len()
    }

    pub fn contains(&self, header: u64) -> bool {
        self.waiting.iter().chain(&self.draining).any(|b| b.header == header)
    }

    pub fn write(&mut self, buffer: Buffer) {
        self.waiting.push_back(buffer);
        self.arm();
    }

    /// Starts the loop of the first buffer when it is its turn.
    fn arm(&mut self) {
        if self.current == 0
            && self.passes.is_none()
            && let Some(first) = self.waiting.front().filter(|b| b.begins_loop)
        {
            (self.passes, self.heard) = (Some(first.loops.max(1)), false);
        }
    }

    /// The buffer whose samples come next.
    pub fn next(&self) -> Option<Buffer> {
        self.waiting.get(self.current).copied()
    }

    /// `bytes` of that buffer were pushed.
    pub fn took(&mut self, bytes: usize) {
        if let Some(buffer) = self.waiting.get_mut(self.current) {
            buffer.at += bytes;
            self.heard |= bytes > 0;
        }
    }

    /// That buffer has no more to give; `pushed` is the device's count of frames now.
    pub fn advance(&mut self, pushed: u64) {
        let Some(buffer) = self.waiting.get(self.current) else { return };
        match self.passes {
            None => self.finish(1, pushed),
            Some(_) if !buffer.ends_loop => self.current += 1,
            Some(passes) if passes > 1 && self.heard => {
                self.waiting.iter_mut().take(self.current + 1).for_each(|b| b.at = 0);
                (self.current, self.passes, self.heard) = (0, Some(passes - 1), false);
            }
            Some(_) => {
                let count = self.current + 1;
                (self.current, self.passes) = (0, None);
                self.finish(count, pushed);
            }
        }
        self.arm();
    }

    fn finish(&mut self, count: usize, pushed: u64) {
        for mut buffer in self.waiting.drain(..count.min(self.waiting.len())) {
            buffer.end = pushed;
            self.draining.push_back(buffer);
        }
    }

    /// `waveOutBreakLoop`: the running pass is the last one.
    pub fn break_loop(&mut self) {
        if let Some(passes) = &mut self.passes {
            *passes = 1;
        }
    }

    /// Takes the oldest buffer of which every frame is among the first `played`; its header.
    pub fn done(&mut self, played: u64) -> Option<u64> {
        self.draining.front().filter(|b| b.end <= played)?;
        self.draining.pop_front().map(|b| b.header)
    }

    pub fn is_draining(&self) -> bool {
        !self.draining.is_empty()
    }

    /// `waveOutReset`: every header, in the order of writing.
    pub fn clear(&mut self) -> Vec<u64> {
        (self.current, self.passes) = (0, None);
        self.draining.drain(..).chain(self.waiting.drain(..)).map(|b| b.header).collect()
    }
}

/// Checks of the order of loops, for `selftest`.
pub(super) fn selftest() -> bool {
    // the headers in the order they are pushed, each buffer of one frame
    let play = |queue: &mut Queue, limit: usize| {
        let mut order = Vec::new();
        while let Some(buffer) = queue.next().filter(|_| order.len() < limit) {
            order.push(buffer.header);
            queue.took(buffer.length - buffer.at);
            queue.advance(order.len() as u64);
        }
        order
    };
    let buffer = |header, begins_loop, ends_loop, loops, length| Buffer {
        header,
        length,
        begins_loop,
        ends_loop,
        loops,
        ..Buffer::default()
    };
    let mut queue = Queue::default();
    queue.write(buffer(1, false, false, 0, 2));
    queue.write(buffer(2, true, false, 2, 2));
    queue.write(buffer(3, false, true, 0, 2));
    queue.write(buffer(4, true, true, 0, 2));
    let nested = play(&mut queue, 16) == [1, 2, 3, 2, 3, 4] && queue.done(1) == Some(1) && queue.done(4).is_none();
    let finished = queue.done(6) == Some(2) && queue.done(6) == Some(3) && queue.done(6) == Some(4) && queue.is_empty();
    queue.write(buffer(5, true, true, u32::MAX, 2));
    let endless = play(&mut queue, 8).len() == 8;
    queue.break_loop();
    let broken = play(&mut queue, 8) == [5] && queue.clear() == [5];
    queue.write(buffer(6, true, true, u32::MAX, 0));
    nested && finished && endless && broken && play(&mut queue, 8) == [6]
}
