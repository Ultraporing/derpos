//! Receiving from a connected pair or a loopback connection: the pipe end that stands for the socket.

use super::*;

impl Process {
    /// recv and recvmsg: the bytes stored (or, for a message cut with MSG_TRUNC, its length) and whether it was cut.
    pub(super) fn receive_stream(
        &mut self,
        end: &PipeEnd,
        vectors: &[(u64, u64)],
        flags: u64,
    ) -> Result<(i64, bool), i64> {
        if !end.can_read() {
            return Err(EBADF);
        }
        if !self.writable(vectors) {
            return Err(EFAULT);
        }
        let room = Self::room(vectors);
        let message = end.pipe.is_message();
        let peek = flags & MSG_PEEK != 0;
        // a look at a message waits for one even with no room: that is how its size is asked
        if room == 0 && !(message && peek) {
            return Ok((0, false));
        }
        let all = flags & MSG_WAITALL != 0 && !peek && !message;
        let message_read = end.message_read.load(Ordering::Relaxed);
        let nonblock = flags & MSG_DONTWAIT != 0 || end.nonblock.load(Ordering::Acquire);
        let timeout = end.timeout.load(Ordering::Acquire);
        let start = cpu::ticks();
        let mut got = Vec::new();
        loop {
            // the writers are looked at first: bytes written before the last close are still read
            let open = end.pipe.writers.load(Ordering::Acquire) != 0;
            if peek {
                let (data, whole) = end.pipe.peek(room);
                if whole > 0 || !open {
                    self.scatter(vectors, &data)?;
                    let n = if message && flags & MSG_TRUNC != 0 { whole } else { data.len() };
                    return Ok((n as i64, message && whole > data.len()));
                }
            } else {
                let (data, _, passed) = end.pipe.take_passed(room - got.len(), message_read);
                let some = !data.is_empty();
                got.extend_from_slice(&data);
                if some {
                    task::wake(key(&*end.pipe)); // room for a waiting writer
                }
                let ended = if some { !all || got.len() >= room } else { !open };
                if passed.is_some() || ended {
                    self.passed = passed;
                    break;
                }
                if some {
                    continue;
                }
            }
            let late = timeout != 0 && cpu::ticks() >= start + timeout;
            if nonblock || late || self.interrupted() {
                if !got.is_empty() {
                    break;
                }
                return Err(if self.interrupted() { EINTR } else { EAGAIN });
            }
            self.sleep_unlocked(key(&*end.pipe));
        }
        self.scatter(vectors, &got)?;
        Ok((got.len() as i64, false))
    }
}
