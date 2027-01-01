//! Named Unix stream sockets (path or abstract name) of one run: a program and the processes it forks. Nothing is
//! written to a volume, and another run cannot connect. A connection is a pair of pipes, as `socketpair` makes it.

use super::*;
use alloc::collections::VecDeque;
use pipe::{Pipe, PipeEnd};

/// Names bound in one run.
const NAMES: usize = 32;
/// Connections that wait to be accepted, per listener.
const BACKLOG: u64 = 16;

pub(in super::super) struct Unix {
    message: bool,
    pub(super) nonblock: AtomicBool,
    name: Lock<Option<String>>,
    /// Some once `listen` was called: the server ends that wait, and how many may.
    queue: Lock<Option<(VecDeque<PipeEnd>, usize)>>,
    arrived: AtomicU64,
}

/// The bound names; a name stays (refusing) after its socket is closed until it is unlinked, as on Linux.
#[derive(Default)]
pub(in super::super) struct Registry(Lock<Vec<(String, Weak<Sock>)>>);

impl Registry {
    pub(in super::super) fn has(&self, name: &str) -> bool {
        self.0.lock().iter().any(|e| e.0 == name)
    }

    /// Takes a name away (unlink); false if it was none.
    pub(in super::super) fn remove(&self, name: &str) -> bool {
        let mut names = self.0.lock();
        let before = names.len();
        names.retain(|e| e.0 != name);
        names.len() != before
    }
}

impl Unix {
    pub(super) fn new(message: bool, nonblock: bool) -> Unix {
        Unix {
            message,
            nonblock: AtomicBool::new(nonblock),
            name: Lock::default(),
            queue: Lock::default(),
            arrived: AtomicU64::new(0),
        }
    }

    pub(super) fn name(&self) -> Option<String> {
        self.name.lock().clone()
    }

    pub(super) fn is_message(&self) -> bool {
        self.message
    }

    pub(super) fn listen(&self, backlog: u64) -> i64 {
        if self.name.lock().is_none() {
            return EINVAL;
        }
        let limit = backlog.clamp(1, BACKLOG) as usize;
        let mut queue = self.queue.lock();
        match queue.as_mut() {
            Some(q) => q.1 = limit,
            None => *queue = Some((VecDeque::new(), limit)),
        }
        0
    }

    pub(super) fn ready(&self, events: i16) -> i16 {
        match self.queue.lock().as_ref() {
            Some(q) if !q.0.is_empty() => events & 1,
            _ => 0,
        }
    }

    pub(super) fn activity(&self) -> u64 {
        self.arrived.load(Ordering::Acquire)
    }
}

/// `struct sockaddr_un`: the name, an abstract one with a leading NUL.
pub(super) fn address_of(name: Option<&str>) -> Vec<u8> {
    let mut raw = (AF_UNIX as u16).to_le_bytes().to_vec();
    if let Some(name) = name {
        raw.extend_from_slice(name.as_bytes());
        if !name.starts_with('\0') {
            raw.push(0);
        }
    }
    raw
}

impl Process {
    fn unix_name(&mut self, raw: &[u8]) -> Result<String, i64> {
        if raw.len() < 3 || raw[..2] != (AF_UNIX as u16).to_le_bytes() {
            return Err(EINVAL);
        }
        let name = &raw[2..];
        let name = match name.iter().position(|&b| b == 0) {
            Some(0) => name, // abstract: all of it, NULs too
            Some(end) => &name[..end],
            None => name,
        };
        let text = core::str::from_utf8(name).map_err(|_| EINVAL)?;
        Ok(if text.starts_with('\0') { text.into() } else { self.in_cwd(text.into()) })
    }

    pub(super) fn unix_bind(&mut self, sock: &Arc<Sock>, raw: &[u8]) -> i64 {
        let Sock::Unix(unix) = &**sock else { return EINVAL };
        let name = match self.unix_name(raw) {
            Ok(name) => name,
            Err(e) => return e,
        };
        if unix.name.lock().is_some() {
            return EINVAL;
        }
        if !name.starts_with('\0') && self.lookup(&name).is_ok() {
            return EADDRINUSE;
        }
        let mut names = self.shared.unix.0.lock();
        if names.iter().any(|e| e.0 == name) {
            return EADDRINUSE;
        }
        if names.len() >= NAMES {
            return ENOMEM;
        }
        names.push((name.clone(), Arc::downgrade(sock)));
        *unix.name.lock() = Some(name);
        0
    }

    pub(super) fn unix_connect(&mut self, descriptor: u64, unix: &Unix, raw: &[u8]) -> i64 {
        let name = match self.unix_name(raw) {
            Ok(name) => name,
            Err(e) => return e,
        };
        if unix.queue.lock().is_some() {
            return EINVAL;
        }
        // the desktop's compositor, unless the run has a server of its own under that name
        if name == super::super::wayland::SOCKET && !unix.message && !self.shared.unix.has(&name) {
            return self.wayland_connect(descriptor, unix.nonblock.load(Ordering::Acquire));
        }
        let server = self.shared.unix.0.lock().iter().find(|e| e.0 == name).map(|e| e.1.clone());
        let Some(server) = server else { return ENOENT };
        let Some(server) = server.upgrade() else { return ECONNREFUSED };
        let Sock::Unix(server) = &*server else { return ECONNREFUSED };
        if server.message != unix.message {
            return ECONNREFUSED;
        }
        let (out, back) = (Pipe::of_type(unix.message), Pipe::of_type(unix.message));
        let near = PipeEnd::build(&back, false, Some(&out));
        let far = PipeEnd::build(&out, false, Some(&back));
        for end in [&near, &far] {
            end.message_read.store(unix.message, Ordering::Relaxed);
        }
        near.nonblock.store(unix.nonblock.load(Ordering::Acquire), Ordering::Release);
        {
            let mut queue = server.queue.lock();
            let Some((waiting, limit)) = queue.as_mut() else { return ECONNREFUSED };
            if waiting.len() >= *limit {
                return EAGAIN;
            }
            waiting.push_back(far);
        }
        server.arrived.fetch_add(1, Ordering::AcqRel);
        task::wake(key(&*self.shared.events));
        // this descriptor is now an end of the connection
        let Some(file) = self.file(descriptor) else { return EBADF };
        (file.special, file.pipe) = (None, Some(near));
        0
    }

    pub(super) fn unix_accept(&mut self, unix: &Unix, address: u64, length: u64, flags: u64) -> i64 {
        loop {
            let got = match unix.queue.lock().as_mut() {
                Some((waiting, _)) => waiting.pop_front(),
                None => return EINVAL,
            };
            if let Some(end) = got {
                end.nonblock.store(flags & SOCK_NONBLOCK != 0, Ordering::Release);
                let descriptor = self.add_pipe(end);
                if descriptor >= 0 {
                    if self.put_sockaddr(address, length, &address_of(None)) != 0 {
                        self.close(descriptor as u64);
                        return EFAULT;
                    }
                    return self.close_on_exec(descriptor, flags & SOCK_CLOEXEC != 0);
                }
                return descriptor;
            }
            if unix.nonblock.load(Ordering::Acquire) {
                return EAGAIN;
            }
            if self.interrupted() {
                return EINTR;
            }
            self.sleep_unlocked(key(&*self.shared.events));
        }
    }

    pub(super) fn add_pipe(&mut self, end: PipeEnd) -> i64 {
        let free = self.files.iter().position(Option::is_none).unwrap_or(self.files.len());
        if free >= crate::limits::open_files() {
            return EMFILE;
        }
        let file = OpenFile {
            pipe: Some(end),
            device: None,
            path: String::new(),
            data: Arc::default(),
            at: Arc::default(),
            writing: false,
            dir: false,
            ranged: None,
            special: None,
        };
        self.add_file(Some(file), free)
    }
}
