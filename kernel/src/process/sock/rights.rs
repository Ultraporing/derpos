//! Descriptors passed over a connected Unix socket (SCM_RIGHTS). They travel with the bytes of the pipe they were sent
//! into (pipe.rs) until a `recvmsg` takes them; a plain `read` closes them. What waits in a pipe can never lead back
//! to that pipe, so nothing keeps itself alive, and only a few descriptors are under way at a time.

use super::*;
use crate::sync::Lock;

/// Descriptors in one message, as Linux has it (libwayland sends up to 28).
const PER_MESSAGE: usize = 253;
/// The most control data looked at.
const CONTROL: u64 = 1064;
const SOL_SOCKET: u32 = 1;
const SCM_RIGHTS: u32 = 1;
pub(super) const MSG_CTRUNC: u32 = 8;
const ETOOMANYREFS: i64 = -109;

static FLYING: AtomicUsize = AtomicUsize::new(0);
/// The bytes of file contents that those descriptors hold. Every program is charged with them (held.rs): their
/// sender may have closed its own descriptors, or ended.
static FLYING_BYTES: AtomicUsize = AtomicUsize::new(0);

pub(in super::super) fn flying_bytes() -> usize {
    FLYING_BYTES.load(Ordering::Acquire)
}
/// Held while a sender looks for a cycle and queues, so that two senders cannot close one between them.
static SENDING: Lock<()> = Lock::new(());

/// The descriptors of one message, the bytes they hold, and whether they count as under way.
pub(in super::super) struct Passed(Vec<OpenFile>, usize, bool);

impl Passed {
    pub(in super::super) fn new(files: Vec<OpenFile>) -> Option<Passed> {
        let count = files.len();
        if FLYING.fetch_add(count, Ordering::AcqRel) + count > crate::limits::passed_descriptors() {
            FLYING.fetch_sub(count, Ordering::AcqRel);
            return None;
        }
        let bytes = files.iter().map(|f| f.data.len()).sum();
        let most = (crate::limits::program_memory() / 4).min(crate::mem::spare() as u64) as usize;
        if FLYING_BYTES.fetch_add(bytes, Ordering::AcqRel).saturating_add(bytes) > most {
            FLYING_BYTES.fetch_sub(bytes, Ordering::AcqRel);
            FLYING.fetch_sub(count, Ordering::AcqRel);
            return None;
        }
        Some(Passed(files, bytes, true))
    }

    /// One the Wayland server sends. It is bounded by what each client may leave untaken, so it takes nothing from
    /// what programs may have under way: a client that does not read stops nobody else.
    pub(in super::super) fn of_server(file: OpenFile) -> Passed {
        Passed(alloc::vec![file], 0, false)
    }

    pub(in super::super) fn take(mut self) -> Vec<OpenFile> {
        let files = core::mem::take(&mut self.0);
        if self.2 {
            FLYING.fetch_sub(files.len(), Ordering::AcqRel);
        }
        FLYING_BYTES.fetch_sub(core::mem::take(&mut self.1), Ordering::AcqRel);
        files
    }
}

impl Drop for Passed {
    fn drop(&mut self) {
        if self.2 {
            FLYING.fetch_sub(self.0.len(), Ordering::AcqRel);
        }
        FLYING_BYTES.fetch_sub(self.1, Ordering::AcqRel);
    }
}

/// Whether `target` can be reached from `files` through what waits in their pipes.
fn leads_to(files: &[OpenFile], target: &Arc<Pipe>) -> bool {
    let ends = |file: &OpenFile| {
        let end = file.pipe.as_ref();
        [end.map(|e| e.pipe.clone()), end.and_then(|e| e.out.clone())].into_iter().flatten()
    };
    let mut pipes: Vec<Arc<Pipe>> = files.iter().flat_map(ends).collect();
    let mut at = 0;
    while at < pipes.len() {
        let pipe = pipes[at].clone();
        for (_, passed) in pipe.rights.lock().iter() {
            for next in passed.0.iter().flat_map(ends) {
                if !pipes.iter().any(|seen| Arc::ptr_eq(seen, &next)) {
                    pipes.push(next);
                }
            }
        }
        at += 1;
    }
    pipes.iter().any(|p| Arc::ptr_eq(p, target))
}

impl Process {
    /// The width of the program's `long`: `struct cmsghdr` is a length that wide, level and type, and messages are
    /// aligned to it.
    fn long(&self) -> usize {
        if self.compat_root != 0 { 4 } else { 8 }
    }

    /// The descriptors the control data of a message names, as copies.
    fn named_descriptors(&mut self, control: u64, length: u64) -> Result<Vec<OpenFile>, i64> {
        if length > CONTROL {
            return Err(EINVAL);
        }
        if !self.accessible(control, length, false) {
            return Err(EFAULT);
        }
        let raw: Vec<u8> = usercopy::vec(control, length as usize);
        let (long, header) = (self.long(), self.long() + 8);
        let (mut at, mut files) = (0, Vec::new());
        while at + header <= raw.len() {
            let mut length = [0; 8];
            length[..long].copy_from_slice(&raw[at..at + long]);
            let size = u64::from_le_bytes(length);
            let word = |i: usize| u32::from_le_bytes(raw[at + i..at + i + 4].try_into().unwrap());
            if size < header as u64 || size > (raw.len() - at) as u64 {
                return Err(EINVAL);
            }
            if (word(long), word(long + 4)) != (SOL_SOCKET, SCM_RIGHTS) {
                return Err(EOPNOTSUPP); // credentials and the like are not there
            }
            for number in raw[at + header..at + size as usize].chunks_exact(4) {
                if files.len() >= PER_MESSAGE {
                    return Err(EINVAL);
                }
                let descriptor = u32::from_le_bytes(number.try_into().unwrap()) as u64;
                files.push(self.passable(descriptor)?);
            }
            at += (size as usize).next_multiple_of(long);
        }
        Ok(files)
    }

    fn passable(&mut self, descriptor: u64) -> Result<OpenFile, i64> {
        let file = self.copy_of(descriptor)?;
        match &file.special {
            // a listener holds connections, an epoll what it watches: either could come to hold itself
            Some(fds::Special::Socket(s)) if matches!(**s, Sock::Unix(_)) => Err(EOPNOTSUPP),
            Some(fds::Special::Epoll(_)) => Err(EOPNOTSUPP),
            _ => Ok(file),
        }
    }

    /// `sendmsg` with control data on a connected Unix socket: all of `data` and the descriptors, or nothing.
    pub(super) fn send_rights(&mut self, end: &PipeEnd, data: &[u8], control: (u64, u64), flags: u64) -> i64 {
        // nothing is passed over a loopback connection, as over one of the network
        if end.names.is_some() {
            return EOPNOTSUPP;
        }
        let files = match self.named_descriptors(control.0, control.1) {
            Ok(files) => files,
            Err(e) => return e,
        };
        let Some(target) = end.target().cloned() else { return EPIPE };
        if files.is_empty() {
            return EINVAL;
        }
        // the descriptors go with bytes: there has to be at least one
        if data.is_empty() || data.len() > PIPE_SIZE {
            return if data.is_empty() { EINVAL } else { EMSGSIZE };
        }
        let Some(mut passed) = Passed::new(files) else { return ETOOMANYREFS };
        let nonblock = end.nonblock.load(Ordering::Acquire) || flags & MSG_DONTWAIT != 0;
        loop {
            if target.readers.load(Ordering::Acquire) == 0 {
                if flags & MSG_NOSIGNAL == 0 {
                    self.send_signal(0, 13); // SIGPIPE
                }
                return EPIPE;
            }
            {
                let _one = SENDING.lock();
                if leads_to(&passed.0, &target) {
                    return EOPNOTSUPP;
                }
                match target.put_passing(data, passed) {
                    Ok(()) => break,
                    Err(back) => passed = back,
                }
            }
            if nonblock {
                return EAGAIN;
            }
            if self.interrupted() {
                return EINTR;
            }
            self.sleep_unlocked(key(&*target));
        }
        task::wake(key(&*target));
        task::wake(key(&*self.shared.events));
        data.len() as i64
    }

    /// Gives the received descriptors to the program: writes the control data into `room` bytes at `control`, and
    /// gives back its length and the message flags. What does not fit is closed.
    pub(super) fn receive_rights(
        &mut self,
        passed: Passed,
        control: u64,
        room: u64,
        cloexec: bool,
    ) -> Result<(u64, u32), i64> {
        let files = passed.take();
        let (long, header) = (self.long(), self.long() + 8);
        let fits = (room.saturating_sub(header as u64) / 4).min(files.len() as u64) as usize;
        let mut cut = fits < files.len();
        let mut numbers = Vec::new();
        for file in files.into_iter().take(fits) {
            let free = self.files.iter().position(Option::is_none).unwrap_or(self.files.len());
            if free >= crate::limits::open_files() {
                cut = true;
                break;
            }
            let descriptor = self.add_file(Some(file), free);
            if descriptor < 0 {
                cut = true; // no memory left for what it holds: closed
                break;
            }
            self.close_on_exec(descriptor, cloexec);
            numbers.extend_from_slice(&(descriptor as u32).to_le_bytes());
        }
        let flags = if cut { MSG_CTRUNC } else { 0 };
        if numbers.is_empty() {
            return Ok((0, flags));
        }
        let size = (header + numbers.len()) as u64;
        let mut message = size.to_le_bytes()[..long].to_vec();
        message.extend_from_slice(&SOL_SOCKET.to_le_bytes());
        message.extend_from_slice(&SCM_RIGHTS.to_le_bytes());
        message.extend_from_slice(&numbers);
        if self.put(control, &message) != 0 {
            // the program never learns their numbers
            for number in numbers.chunks_exact(4) {
                self.close(u32::from_le_bytes(number.try_into().unwrap()) as u64);
            }
            return Err(EFAULT);
        }
        Ok((size.next_multiple_of(long as u64).min(room), flags))
    }
}
