//! Pipes: bytes written at one end are read at the other. Anonymous pipes have a read end and a write end; the ends
//! of a named pipe (named.rs) can do both, and a pipe of message type keeps the boundaries of what was written.

use super::*;
use alloc::collections::VecDeque;
use alloc::sync::Weak;

/// One direction of a pipe.
#[derive(Default)]
pub(super) struct Pipe {
    pub(super) bytes: Lock<VecDeque<u8>>,
    pub(super) readers: AtomicU32,
    pub(super) writers: AtomicU32,
    /// Counts of what was put in and taken out, for edge triggered epolls.
    pub(super) added: AtomicU64,
    pub(super) taken: AtomicU64,
    /// A pipe of message type: the length of each message in `bytes`, oldest first (always more than 0).
    marks: Lock<VecDeque<u32>>,
    message: AtomicBool,
    /// Passed descriptors (sock/rights.rs), each with the number of bytes before the ones it came with.
    pub(super) rights: Lock<VecDeque<(usize, sock::Passed)>>,
}

impl Pipe {
    pub(super) fn of_type(message: bool) -> Arc<Pipe> {
        let pipe = Pipe::default();
        pipe.message.store(message, Ordering::Relaxed);
        Arc::new(pipe)
    }

    pub(super) fn is_message(&self) -> bool {
        self.message.load(Ordering::Relaxed)
    }

    /// Takes up to `length` bytes; in message read mode not past the end of the first message. The flag says the
    /// message goes on (ERROR_MORE_DATA).
    pub(super) fn take(&self, length: usize, message_read: bool) -> (Vec<u8>, bool) {
        let (data, more, _closed) = self.take_passed(length, message_read);
        (data, more)
    }

    /// A look at what `take` would give, and how much there is of it: of a message the first one, else up to the
    /// bytes that descriptors came with.
    pub(super) fn peek(&self, length: usize) -> (Vec<u8>, usize) {
        let bytes = self.bytes.lock();
        let whole = if self.is_message() {
            self.marks.lock().front().map_or(0, |&m| m as usize)
        } else {
            self.rights.lock().iter().map(|r| r.0).find(|&at| at > 0).unwrap_or(usize::MAX).min(bytes.len())
        };
        (bytes.iter().take(length.min(whole)).copied().collect(), whole)
    }

    /// As `take`, with the descriptors that came with the bytes. A read never runs into the bytes of the next ones.
    pub(super) fn take_passed(&self, length: usize, message_read: bool) -> (Vec<u8>, bool, Option<sock::Passed>) {
        let mut bytes = self.bytes.lock();
        let next = self.rights.lock().iter().map(|r| r.0).find(|&at| at > 0).unwrap_or(usize::MAX);
        let taken = self.take_bytes(&mut bytes, length.min(next), message_read);
        let n = taken.0.len();
        let mut passed = None;
        if n > 0 {
            self.taken.fetch_add(1, Ordering::AcqRel);
            let mut rights = self.rights.lock();
            if rights.front().is_some_and(|r| r.0 == 0) {
                passed = rights.pop_front().map(|r| r.1);
            }
            rights.iter_mut().for_each(|r| r.0 = r.0.saturating_sub(n));
        }
        drop(bytes); // what was passed may be closed by the caller, which takes locks of its own
        (taken.0, taken.1, passed)
    }

    /// Adds all of `data` with `passed`, or gives that back while there is no room.
    pub(super) fn put_passing(&self, data: &[u8], passed: sock::Passed) -> Result<(), sock::Passed> {
        let mut bytes = self.bytes.lock();
        if bytes.len() + data.len() > PIPE_SIZE
            || crate::mem::spare() < PIPE_SIZE
            || bytes.try_reserve(data.len()).is_err()
        {
            return Err(passed);
        }
        self.rights.lock().push_back((bytes.len(), passed));
        bytes.extend(data);
        if self.is_message() {
            self.marks.lock().push_back(data.len() as u32);
        }
        self.added.fetch_add(1, Ordering::AcqRel);
        Ok(())
    }

    fn take_bytes(&self, bytes: &mut VecDeque<u8>, length: usize, message_read: bool) -> (Vec<u8>, bool) {
        if !self.is_message() {
            let n = bytes.len().min(length);
            return (bytes.drain(..n).collect(), false);
        }
        let mut marks = self.marks.lock();
        let first = marks.front().copied().unwrap_or(0) as usize;
        if message_read {
            let n = first.min(length);
            let data: Vec<u8> = bytes.drain(..n).collect();
            let more = n < first;
            match marks.front_mut() {
                Some(mark) if more => *mark -= n as u32,
                _ => drop(marks.pop_front()),
            }
            return (data, more);
        }
        // byte read mode on a pipe of message type: the bytes of any messages, which are used up as they are read
        let n = bytes.len().min(length);
        let mut left = n;
        while left > 0 {
            match marks.front_mut() {
                Some(mark) if *mark as usize > left => {
                    *mark -= left as u32;
                    left = 0;
                }
                Some(mark) => {
                    left -= *mark as usize;
                    marks.pop_front();
                }
                None => break,
            }
        }
        (bytes.drain(..n).collect(), false)
    }

    /// Adds as much of `data` as there is room for; how much that was.
    pub(super) fn put_stream(&self, data: &[u8]) -> usize {
        let mut bytes = self.bytes.lock();
        let mut n = data.len().min(PIPE_SIZE.saturating_sub(bytes.len()));
        if crate::mem::spare() < PIPE_SIZE || bytes.try_reserve(n).is_err() {
            n = 0;
        }
        if n > 0 {
            bytes.extend(&data[..n]);
            self.added.fetch_add(1, Ordering::AcqRel);
        }
        n
    }

    /// Adds a whole message if it fits; false when there is not room yet.
    pub(super) fn put_message(&self, data: &[u8]) -> bool {
        let mut bytes = self.bytes.lock();
        if bytes.len() + data.len() > PIPE_SIZE
            || crate::mem::spare() < PIPE_SIZE
            || bytes.try_reserve(data.len()).is_err()
        {
            return false;
        }
        bytes.extend(data);
        self.marks.lock().push_back(data.len() as u32);
        self.added.fetch_add(1, Ordering::AcqRel);
        true
    }
}

/// One end of a pipe. Copies (dup, fork) count, so the other end sees the last close. An end of a named pipe can
/// also write to a second pipe, the other direction.
pub(super) struct PipeEnd {
    pub(super) pipe: Arc<Pipe>,
    pub(super) write: bool,
    /// Where a duplex end writes to (`pipe` is where it reads from, `write` false).
    pub(super) out: Option<Arc<Pipe>>,
    /// A socket after `shutdown` of its writing side: it has no `out` any more and is a socket still.
    pub(super) shut: bool,
    /// PIPE_READMODE_MESSAGE: a read gives one message at most.
    pub(super) message_read: Arc<AtomicBool>,
    /// O_NONBLOCK of this handle (shared by its copies): a read or write that would wait says EAGAIN.
    pub(super) nonblock: Arc<AtomicBool>,
    /// SO_RCVTIMEO of a socket's end: the ticks a read waits (shared by its copies); 0: no limit.
    pub(super) timeout: Arc<AtomicU64>,
    /// The server end of a named pipe: its instance.
    pub(super) instance: Option<Arc<named::Instance>>,
    /// A client end of a named pipe holds this; the instance sees it gone with the last client handle.
    pub(super) client: Option<Arc<()>>,
    /// An end of a loopback TCP connection (sock/loopback.rs): its family and addresses.
    pub(super) names: Option<sock::Names>,
}

impl PipeEnd {
    pub(super) fn new(pipe: &Arc<Pipe>, write: bool) -> PipeEnd {
        PipeEnd::build(pipe, write, None)
    }

    pub(super) fn build(pipe: &Arc<Pipe>, write: bool, out: Option<&Arc<Pipe>>) -> PipeEnd {
        let end = PipeEnd {
            pipe: pipe.clone(),
            write,
            out: out.cloned(),
            shut: false,
            message_read: Arc::default(),
            nonblock: Arc::default(),
            timeout: Arc::default(),
            instance: None,
            client: None,
            names: None,
        };
        end.count(true);
        end
    }

    fn count(&self, up: bool) {
        let main = if self.write { &self.pipe.writers } else { &self.pipe.readers };
        for counter in [Some(main), self.out.as_ref().map(|o| &o.writers)].into_iter().flatten() {
            if up {
                counter.fetch_add(1, Ordering::AcqRel);
            } else {
                counter.fetch_sub(1, Ordering::AcqRel);
            }
        }
    }

    /// What a write goes to, or None for an end that cannot write.
    pub(super) fn target(&self) -> Option<&Arc<Pipe>> {
        self.out.as_ref().or(self.write.then_some(&self.pipe))
    }

    /// Whether a read can be done here.
    pub(super) fn can_read(&self) -> bool {
        !self.write
    }

    pub(super) fn weak_client(&self) -> Option<Weak<()>> {
        self.client.as_ref().map(Arc::downgrade)
    }
}

impl Clone for PipeEnd {
    fn clone(&self) -> PipeEnd {
        let end = PipeEnd {
            pipe: self.pipe.clone(),
            write: self.write,
            out: self.out.clone(),
            shut: self.shut,
            message_read: self.message_read.clone(),
            nonblock: self.nonblock.clone(),
            timeout: self.timeout.clone(),
            instance: self.instance.clone(),
            client: self.client.clone(),
            names: self.names,
        };
        end.count(true);
        end
    }
}

impl Drop for PipeEnd {
    fn drop(&mut self) {
        self.count(false);
        task::wake(key(&*self.pipe)); // the other end sees the close
        if let Some(out) = &self.out {
            task::wake(key(&**out));
        }
        if let Some(instance) = &self.instance {
            task::wake(key(&**instance));
        }
    }
}
