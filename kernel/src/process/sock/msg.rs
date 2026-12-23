//! sendto, recvfrom, sendmsg, recvmsg, sendmmsg and recvmmsg. The vectors are copied through kernel memory.

use super::*;

/// The most vectors of one message.
const VECTORS: u64 = 16;
/// The most messages of one sendmmsg or recvmmsg.
const MESSAGES: u64 = 8;
const HEADER: u64 = 56;

/// `struct msghdr`.
struct Header {
    name: u64,
    name_length: u32,
    vectors: Vec<(u64, u64)>,
    control: u64,
    control_length: u64,
}

impl Process {
    fn header(&mut self, address: u64) -> Result<Header, i64> {
        let raw = self.take::<56>(address).ok_or(EFAULT)?;
        let word = |at: usize| u64::from_le_bytes(raw[at..at + 8].try_into().unwrap());
        let count = word(24);
        if count > VECTORS {
            return Err(EMSGSIZE);
        }
        let mut vectors = Vec::new();
        for i in 0..count {
            let entry = word(16).checked_add(i * 16).ok_or(EFAULT)?;
            let v = self.take::<16>(entry).ok_or(EFAULT)?;
            vectors
                .push((u64::from_le_bytes(v[..8].try_into().unwrap()), u64::from_le_bytes(v[8..].try_into().unwrap())));
        }
        let name_length = u32::from_le_bytes(raw[8..12].try_into().unwrap());
        Ok(Header { name: word(0), name_length, vectors, control: word(32), control_length: word(40) })
    }

    /// The bytes of the vectors, at most `CHUNK`.
    fn gather(&mut self, vectors: &[(u64, u64)]) -> Result<Vec<u8>, i64> {
        let mut data = Vec::new();
        for &(at, length) in vectors {
            let n = length.min(CHUNK - data.len() as u64);
            if n == 0 {
                continue;
            }
            if !self.accessible(at, n, false) {
                return Err(EFAULT);
            }
            // SAFETY: checked above to be readable
            data.extend_from_slice(unsafe { core::slice::from_raw_parts(at as *const u8, n as usize) });
        }
        Ok(data)
    }

    fn scatter(&mut self, vectors: &[(u64, u64)], mut data: &[u8]) -> Result<(), i64> {
        for &(at, length) in vectors {
            let n = (length.min(data.len() as u64)) as usize;
            if self.put(at, &data[..n]) != 0 {
                return Err(EFAULT);
            }
            data = &data[n..];
        }
        Ok(())
    }

    fn room(vectors: &[(u64, u64)]) -> usize {
        vectors.iter().fold(0u64, |sum, v| sum.saturating_add(v.1)).min(CHUNK) as usize
    }

    /// Bytes to the socket `descriptor`, to `to` if given.
    fn send_data(&mut self, descriptor: u64, data: Vec<u8>, to: Option<&[u8]>, flags: u64) -> i64 {
        if let Some(sock) = self.sock_of(descriptor) {
            return match &*sock {
                Sock::Inet(s) => self.inet_send(s, &data, to, flags),
                Sock::Unix(_) => ENOTCONN,
            };
        }
        let Some(end) = self.file(descriptor).and_then(|f| f.pipe.clone()) else { return EBADF };
        let Some(target) = end.target().cloned() else { return EPIPE };
        if data.is_empty() {
            return 0;
        }
        let nonblock = end.nonblock.load(Ordering::Acquire) || flags & MSG_DONTWAIT != 0;
        self.put_pipe(&target, data, nonblock, flags & MSG_NOSIGNAL == 0)
    }

    /// Receives into the vectors: the bytes stored, the sender's address and whether a datagram was cut.
    fn receive_into(
        &mut self,
        descriptor: u64,
        vectors: &[(u64, u64)],
        flags: u64,
    ) -> Result<(i64, Option<Vec<u8>>, bool), i64> {
        let room = Self::room(vectors);
        if let Some(sock) = self.sock_of(descriptor) {
            let Sock::Inet(s) = &*sock else { return Err(ENOTCONN) };
            // checked first, so that a datagram is not lost to a bad buffer
            if vectors.iter().any(|&(at, length)| !self.accessible(at, length.min(CHUNK), true)) {
                return Err(EFAULT);
            }
            let (data, from, whole) = self.inet_receive(s, room, flags)?;
            self.scatter(vectors, &data)?;
            let cut = whole > data.len();
            let n = if flags & MSG_TRUNC != 0 && s.is_datagram() { whole } else { data.len() };
            return Ok((n as i64, from.map(|(ip, port)| inet::address_of(ip, port).to_vec()), cut));
        }
        // a connected Unix socket: the first vector that has room. Passed descriptors come to `self.passed`.
        if flags & MSG_PEEK != 0 {
            return Err(EOPNOTSUPP);
        }
        let Some(end) = self.file(descriptor).and_then(|f| f.pipe.clone()) else { return Err(EBADF) };
        let (at, length) = vectors.iter().copied().find(|v| v.1 > 0).unwrap_or((0, 0));
        let before = end.nonblock.load(Ordering::Acquire);
        end.nonblock.store(before || flags & MSG_DONTWAIT != 0, Ordering::Release);
        let done = self.read_pipe(&end, at, length);
        end.nonblock.store(before, Ordering::Release);
        if done < 0 { Err(done) } else { Ok((done, None, false)) }
    }

    pub(in crate::process) fn send_to(
        &mut self,
        descriptor: u64,
        at: u64,
        length: u64,
        flags: u64,
        to: u64,
        size: u64,
    ) -> i64 {
        let data = match self.gather(&[(at, length)]) {
            Ok(data) => data,
            Err(e) => return e,
        };
        let to = match (to != 0).then(|| self.sockaddr(to, size)) {
            Some(Ok(raw)) => Some(raw),
            Some(Err(e)) => return e,
            None => None,
        };
        self.send_data(descriptor, data, to.as_deref(), flags)
    }

    pub(in crate::process) fn receive_from(
        &mut self,
        descriptor: u64,
        at: u64,
        length: u64,
        flags: u64,
        from: u64,
        size: u64,
    ) -> i64 {
        let received = self.receive_into(descriptor, &[(at, length)], flags);
        // only `recvmsg` takes descriptors: those that came with these bytes are closed
        self.passed = None;
        match received {
            Ok((n, sender, _)) => match sender {
                Some(sender) if self.put_sockaddr(from, size, &sender) != 0 => EFAULT,
                Some(_) => n,
                // a stream has no sender to name
                None if from != 0 && self.put(size, &0u32.to_le_bytes()) != 0 => EFAULT,
                None => n,
            },
            Err(e) => e,
        }
    }

    pub(super) fn send_message(&mut self, descriptor: u64, message: u64, flags: u64) -> i64 {
        let header = match self.header(message) {
            Ok(h) => h,
            Err(e) => return e,
        };
        let data = match self.gather(&header.vectors) {
            Ok(data) => data,
            Err(e) => return e,
        };
        if header.control_length != 0 && self.sock_of(descriptor).is_none() {
            let Some(end) = self.file(descriptor).and_then(|f| f.pipe.clone()) else { return EBADF };
            return self.send_rights(&end, &data, (header.control, header.control_length), flags);
        }
        let named = header.name != 0 && header.name_length != 0;
        let to = match named.then(|| self.sockaddr(header.name, header.name_length as u64)) {
            Some(Ok(raw)) => Some(raw),
            Some(Err(e)) => return e,
            None => None,
        };
        self.send_data(descriptor, data, to.as_deref(), flags)
    }

    pub(super) fn receive_message(&mut self, descriptor: u64, message: u64, flags: u64) -> i64 {
        if !self.accessible(message, HEADER, true) {
            return EFAULT;
        }
        let header = match self.header(message) {
            Ok(h) => h,
            Err(e) => return e,
        };
        if header.control_length != 0 && !self.accessible(header.control, header.control_length.min(256), true) {
            return EFAULT;
        }
        self.passed = None;
        let (n, sender, cut) = match self.receive_into(descriptor, &header.vectors, flags) {
            Ok(r) => r,
            Err(e) => return e,
        };
        let (control_used, control_flags) = match self.passed.take() {
            Some(passed) => {
                let cloexec = flags & MSG_CMSG_CLOEXEC != 0;
                match self.receive_rights(passed, header.control, header.control_length, cloexec) {
                    Ok(written) => written,
                    Err(e) => return e,
                }
            }
            None => (0, 0),
        };
        let mut name_length = 0u32;
        if let (true, Some(sender)) = (header.name != 0, sender) {
            let room = (header.name_length as usize).min(sender.len());
            if self.put(header.name, &sender[..room]) != 0 {
                return EFAULT;
            }
            name_length = sender.len() as u32;
        }
        let flags_out: u32 = if cut { MSG_TRUNC as u32 } else { 0 } | control_flags;
        let written = [
            self.put(message + 8, &name_length.to_le_bytes()),
            self.put(message + 40, &control_used.to_le_bytes()),
            self.put(message + 48, &flags_out.to_le_bytes()),
        ];
        if written != [0; 3] { EFAULT } else { n }
    }

    /// sendmmsg and recvmmsg: `struct mmsghdr` is a msghdr and the bytes moved, 64 bytes.
    pub(super) fn send_messages(&mut self, descriptor: u64, messages: u64, count: u64, flags: u64) -> i64 {
        for i in 0..count.min(MESSAGES) {
            let at = messages.wrapping_add(i * 64);
            let n = self.send_message(descriptor, at, flags);
            if n < 0 || self.put(at.wrapping_add(HEADER), &(n as u32).to_le_bytes()) != 0 {
                return match i {
                    0 if n < 0 => n,
                    0 => EFAULT,
                    _ => i as i64,
                };
            }
        }
        count.min(MESSAGES) as i64
    }

    pub(super) fn receive_messages(&mut self, descriptor: u64, messages: u64, count: u64, flags: u64) -> i64 {
        for i in 0..count.min(MESSAGES) {
            let at = messages.wrapping_add(i * 64);
            // after the first one only what is there
            let flags = if i > 0 { flags | MSG_DONTWAIT } else { flags };
            let n = self.receive_message(descriptor, at, flags);
            if n < 0 || self.put(at.wrapping_add(HEADER), &(n as u32).to_le_bytes()) != 0 {
                return match i {
                    0 if n < 0 => n,
                    0 => EFAULT,
                    _ => i as i64,
                };
            }
        }
        count.min(MESSAGES) as i64
    }
}
