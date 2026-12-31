//! Reading and writing descriptors, pipes and dup.

use super::dri::EBUSY;
use super::*;

impl Process {
    fn read_input(&mut self, address: u64, length: u64) -> i64 {
        let length = length.min(4096);
        if !self.accessible(address, length, true) {
            return EFAULT;
        }
        loop {
            // the end is looked at first: lines typed before it are still read
            let end = self.shared.input_end.load(Ordering::Acquire) || self.shared.kill.load(Ordering::Acquire);
            let data: Vec<u8> = {
                let mut input = self.shared.input.lock();
                let n = input.len().min(length as usize);
                input.drain(..n).collect()
            };
            if !data.is_empty() || length == 0 || end {
                usercopy::write_slice(address, &data);
                return data.len() as i64;
            }
            if self.shared.tty_nowait.load(Ordering::Acquire) {
                return 0; // raw mode with VMIN 0
            }
            // a signal (Ctrl+C) that the program handles ends the read, as does TerminateProcess; what kills the
            // process is acted on when the call returns
            if self.interrupted() {
                return EINTR;
            }
            self.sleep_unlocked(key(&self.shared.input));
        }
    }

    pub(super) fn read(&mut self, descriptor: u64, address: u64, length: u64) -> i64 {
        if descriptor == 0 && self.stdio[0].is_none() {
            return self.read_input(address, length);
        }
        if self.file(descriptor).is_some_and(|f| devfs::is_terminal(&f.path)) {
            return self.read_input(address, length);
        }
        if let Some(n) = self.read_pseudo(descriptor, address, length) {
            return n;
        }
        if let Some((which, nonblock)) = self.device(descriptor) {
            return self.read_device(which, nonblock, address, length);
        }
        if self.sock_of(descriptor).is_some() {
            return self.receive_from(descriptor, address, length, 0, 0, 0);
        }
        if let Some(n) = self.memfd_io(descriptor, address, length, false) {
            return n;
        }
        if let Some(special) = self.file(descriptor).and_then(|f| f.special.clone()) {
            return self.read_special(&special, address, length);
        }
        if let Some(end) = self.file(descriptor).and_then(|f| f.pipe.clone()) {
            let n = self.read_pipe(&end, address, length);
            self.passed = None; // a plain read closes what came with the bytes
            return n;
        }
        let Some(file) = self.file(descriptor).filter(|f| !f.dir) else { return EBADF };
        if let Some(size) = file.size() {
            let (path, at) = (file.path.clone(), file.at());
            let length = (length as usize).min(1 << 20).min(size.saturating_sub(at as u64) as usize);
            if !self.accessible(address, length as u64, true) {
                return EFAULT;
            }
            let bytes = match self.ask(Request::ReadAt(path, at as u64, length)) {
                Ok(bytes) => bytes,
                Err(_) => return EIO,
            };
            let n = bytes.len().min(length);
            usercopy::write_slice(address, &bytes[..n]);
            if let Some(file) = self.file(descriptor) {
                file.set_at(at + n);
            }
            return n as i64;
        }
        // the position may lie past the end (seek, or the file was cut): nothing is there
        let at = file.at().min(file.data.len());
        let available = file.data.len() - at;
        let length = (length as usize).min(available);
        if !self.accessible(address, length as u64, true) {
            return EFAULT;
        }
        let Some(file) = self.file(descriptor) else { return EBADF };
        usercopy::write_slice(address, &file.data[at..at + length]);
        file.set_at(at + length);
        length as i64
    }

    pub(super) fn read_pipe(&mut self, end: &PipeEnd, address: u64, length: u64) -> i64 {
        if !end.can_read() {
            return EBADF;
        }
        let length = length.min(1 << 16);
        if length == 0 {
            return 0; // no buffer is needed for nothing
        }
        if !self.accessible(address, length, true) {
            return EFAULT;
        }
        let timeout = end.timeout.load(Ordering::Acquire);
        let start = cpu::ticks();
        loop {
            // the writers are looked at first: bytes written before the last close are still read
            let open = end.pipe.writers.load(Ordering::Acquire) != 0;
            let (data, more, passed) = end.pipe.take_passed(length as usize, end.message_read.load(Ordering::Relaxed));
            if !data.is_empty() || !open {
                self.passed = passed;
                usercopy::write_slice(address, &data);
                if !data.is_empty() {
                    task::wake(key(&*end.pipe)); // room for a waiting writer
                }
                self.winx.more_data = more; // ReadFile says ERROR_MORE_DATA
                return data.len() as i64;
            }
            if end.nonblock.load(Ordering::Acquire) || timeout != 0 && cpu::ticks() >= start + timeout {
                return EAGAIN;
            }
            if self.interrupted() {
                return EINTR;
            }
            self.sleep_unlocked(key(&*end.pipe));
        }
    }

    pub(super) fn write_pipe(&mut self, end: &PipeEnd, address: u64, length: u64, signal: bool) -> i64 {
        let Some(target) = end.target().cloned() else { return if end.shut { EPIPE } else { EBADF } };
        let length = length.min(1 << 20);
        if length == 0 {
            return 0; // no buffer is needed for nothing
        }
        if !self.accessible(address, length, false) {
            return EFAULT;
        }
        let data = usercopy::vec::<u8>(address, length as usize);
        self.put_pipe(&target, data, end.nonblock.load(Ordering::Acquire), signal)
    }

    /// Bytes into a pipe: all of them (waiting for room), or as many as fit with O_NONBLOCK.
    pub(super) fn put_pipe(&mut self, target: &Arc<Pipe>, data: Vec<u8>, nonblock: bool, signal: bool) -> i64 {
        // what waits in pipes lies in the kernel's heap: its reserve stays
        if crate::mem::spare() < PIPE_SIZE {
            return ENOMEM;
        }
        let length = data.len();
        let message = target.is_message();
        if message && data.len() > PIPE_SIZE {
            return EINVAL;
        }
        let mut done = 0;
        // a message goes in whole or not at all; an empty one is nothing
        while done < data.len() {
            if target.readers.load(Ordering::Acquire) == 0 {
                if signal && !self.windows && done == 0 {
                    self.send_signal(0, 13); // SIGPIPE: what ends the writer of `yes | head` quietly
                }
                return if done > 0 { done as i64 } else { EPIPE };
            }
            if message {
                if target.put_message(&data) {
                    done = data.len();
                }
            } else {
                let mut bytes = target.bytes.lock();
                let room = PIPE_SIZE.saturating_sub(bytes.len()).min(data.len() - done);
                if bytes.try_reserve(room).is_err() {
                    return if done > 0 { done as i64 } else { ENOMEM };
                }
                bytes.extend(&data[done..done + room]);
                if room > 0 {
                    target.added.fetch_add(1, Ordering::AcqRel);
                }
                done += room;
            }
            task::wake(key(&**target));
            task::wake(key(&*self.shared.events)); // a poll or epoll_wait
            if done < data.len() {
                if nonblock {
                    return if done > 0 { done as i64 } else { EAGAIN };
                }
                if self.interrupted() {
                    // what is in the pipe counts: a restarted call would send it twice
                    return if done > 0 { done as i64 } else { EINTR };
                }
                self.sleep_unlocked(key(&**target));
            }
        }
        length as i64
    }

    /// pipe2: two descriptors, read end first.
    pub(super) fn pipe(&mut self, address: u64, flags: u64) -> i64 {
        // O_NONBLOCK, O_CLOEXEC and O_DIRECT (packet mode is not supported and means nothing here)
        if flags & !(0o4000 | 0o2000000 | 0o40000) != 0 {
            return EINVAL;
        }
        if !self.accessible(address, 8, true) {
            return EFAULT;
        }
        match self.new_pipe() {
            Ok((read, write)) => {
                for end in [read, write] {
                    self.close_on_exec(end as i64, flags & O_CLOEXEC != 0);
                    if let Some(file) = self.file(end) {
                        file.set_nonblock(flags & 0o4000 != 0);
                    }
                }
                usercopy::write(address, [read as i32, write as i32]);
                0
            }
            Err(error) => error,
        }
    }

    /// A pipe's two descriptors, read end first.
    pub(super) fn new_pipe(&mut self) -> Result<(u64, u64), i64> {
        let pipe = Arc::new(Pipe::default());
        self.add_pipe_ends(PipeEnd::new(&pipe, false), PipeEnd::new(&pipe, true))
    }

    /// Two new descriptors for two ends.
    pub(super) fn add_pipe_ends(&mut self, one: PipeEnd, two: PipeEnd) -> Result<(u64, u64), i64> {
        let open = |end: PipeEnd| OpenFile {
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
        let first = self.files.iter().position(Option::is_none).unwrap_or(self.files.len());
        let used = self.files.iter().filter(|f| f.is_some()).count();
        if used + 2 > crate::limits::open_files() {
            return Err(EMFILE);
        }
        let read = self.add_file(Some(open(one)), first);
        let second = self.files.iter().position(Option::is_none).unwrap_or(self.files.len());
        let write = self.add_file(Some(open(two)), second);
        Ok((read as u64, write as u64))
    }

    /// dup, dup2, dup3: `new` is the wanted descriptor, or None for the lowest free one.
    pub(super) fn duplicate(&mut self, old: u64, new: Option<u64>) -> i64 {
        self.duplicate_from(old, new, 3)
    }

    /// Like `duplicate`; without a wanted descriptor the lowest free one that is `minimum` or more (F_DUPFD).
    pub(super) fn duplicate_from(&mut self, old: u64, new: Option<u64>, minimum: u64) -> i64 {
        if new.is_none() && minimum >= 3 + crate::limits::open_files() as u64 {
            return EINVAL;
        }
        let mut copy = match self.copy_of(old) {
            Ok(copy) => Some(copy),
            // 0, 1 or 2 that is the terminal copied onto 0, 1 or 2 stays the terminal
            Err(EBADF) if old < 3 && (self.windows || new.is_some_and(|n| n < 3)) => None,
            Err(e) => return e,
        };
        // back onto 0, 1 or 2 a copy of the terminal is the terminal again
        if new.is_some_and(|n| n < 3) && copy.as_ref().is_some_and(|f| devfs::is_terminal(&f.path)) {
            copy = None;
        }
        match new {
            Some(n) if n == old => n as i64,
            Some(n) if self.reserved_descriptor(n) => EBUSY,
            Some(n) if n < 3 => {
                self.stdio[n as usize] = copy; // None: back to the terminal
                n as i64
            }
            Some(n) => {
                let Some(copy) = copy else { return EBADF };
                let index = (n - 3) as usize;
                if index >= crate::limits::open_files() {
                    return EBADF;
                }
                if index >= self.files.len() {
                    self.files.resize(index + 1, None);
                }
                self.files[index] = Some(copy);
                self.cloexec.remove(&n); // a copy stays open over execve
                n as i64
            }
            None => {
                let Some(copy) = copy else { return EBADF };
                let from = minimum.saturating_sub(3) as usize;
                let free =
                    (from..self.files.len()).find(|&i| self.files[i].is_none()).unwrap_or(self.files.len().max(from));
                if free >= crate::limits::open_files() {
                    return EMFILE;
                }
                if free > self.files.len() {
                    self.files.resize(free, None);
                }
                self.add_file(Some(copy), free)
            }
        }
    }

    /// A copy of what a descriptor stands for, as `dup` makes it. 0, 1 and 2 give a copy of the terminal (a shell
    /// saves them so).
    pub(super) fn copy_of(&mut self, descriptor: u64) -> Result<OpenFile, i64> {
        if descriptor >= 3 {
            let error = self.write_through(descriptor);
            if error != 0 {
                return Err(error);
            }
            return self.file(descriptor).cloned().ok_or(EBADF);
        }
        match self.stdio[descriptor as usize].clone() {
            Some(file) => Ok(file),
            None if !self.windows => Ok(devfs::terminal(descriptor as usize)),
            None => Err(EBADF),
        }
    }

    pub(super) fn write(&mut self, descriptor: u64, address: u64, length: u64) -> i64 {
        if self.sock_of(descriptor).is_some() {
            return self.send_to(descriptor, address, length, 0, 0, 0);
        }
        if let Some(n) = self.memfd_io(descriptor, address, length, true) {
            return n;
        }
        if let Some(special) = self.file(descriptor).and_then(|f| f.special.clone()) {
            return self.write_special(&special, address, length);
        }
        if let Some(n) = self.write_pseudo(descriptor, length) {
            return n;
        }
        if self.file(descriptor).is_some_and(|f| f.path == NUL_PATH) {
            return length.min(1 << 20) as i64; // NUL takes everything
        }
        if let Some(end) = self.file(descriptor).and_then(|f| f.pipe.clone()) {
            return self.write_pipe(&end, address, length, true);
        }
        let console = (descriptor == 1 || descriptor == 2) && self.stdio[descriptor as usize].is_none()
            || self.file(descriptor).is_some_and(|f| devfs::is_terminal(&f.path));
        let length = length.min(if console { 4096 } else { 1 << 20 });
        if !console && self.file(descriptor).is_none_or(|f| !f.writing) {
            return EBADF;
        }
        if !self.accessible(address, length, false) {
            return EFAULT;
        }
        // copied, so that user memory is not read under the console lock
        let data = usercopy::vec::<u8>(address, length as usize);
        self.write_data(descriptor, data, console)
    }

    /// Bytes to the terminal or a file that is open for writing (sendfile gives it kernel memory).
    pub(super) fn write_data(&mut self, descriptor: u64, data: Vec<u8>, console: bool) -> i64 {
        if !console && let Some(n) = self.write_pseudo(descriptor, data.len() as u64) {
            return n;
        }
        let length = data.len() as u64;
        if console {
            console::print_for(self.output_terminal, &console::text_from_bytes(&data));
        } else if let Some(file) = self.file(descriptor) {
            let start = file.at();
            let end = start + data.len();
            if file.ranged.is_none() && end > FILE_LIMIT {
                // grew past what is held in memory: stored as it is, from here on written through
                let (path, contents) = (file.path.clone(), Arc::unwrap_or_clone(core::mem::take(&mut file.data)));
                let size = contents.len() as u64;
                if let Err(e) = self.ask(Request::Store(path, contents)) {
                    return Self::errno(e);
                }
                let Some(file) = self.file(descriptor) else { return EBADF };
                file.set_ranged(size);
            }
            let Some(file) = self.file(descriptor) else { return EBADF };
            if file.ranged.is_some() {
                let (path, at) = (file.path.clone(), start as u64);
                if let Err(e) = self.ask(Request::WriteAt(path, at, data)) {
                    return Self::errno(e);
                }
                if let Some(file) = self.file(descriptor) {
                    file.set_at(end);
                    if let Some(size) = &file.ranged {
                        size.fetch_max(end as u64, Ordering::AcqRel);
                    }
                }
                return length as i64;
            }
            if end > FILE_LIMIT {
                return EFBIG;
            }
            let length = file.data.len().max(end);
            match self.buffer(descriptor, length) {
                Ok(contents) => contents[start..end].copy_from_slice(&data),
                Err(error) => return error,
            }
            if let Some(file) = self.file(descriptor) {
                file.set_at(end);
            }
        }
        length as i64
    }

    /// readv and writev: the vectors one after the other, stopping at a short transfer. A 32 bit program's vectors
    /// are two 32 bit words each.
    pub(super) fn vectored(&mut self, write: bool, descriptor: u64, vectors: u64, count: u64) -> i64 {
        if count > 16 {
            return EINVAL;
        }
        let narrow = self.compat_root != 0;
        let size = if narrow { 8 } else { 16 };
        if !self.accessible(vectors, count * size, false) {
            return EFAULT;
        }
        let mut total = 0;
        for i in 0..count {
            let at = vectors + i * size;
            let [address, length] = if narrow {
                let [address, length] = usercopy::read::<[u32; 2]>(at);
                [BASE + address as u64, length as u64]
            } else {
                usercopy::read::<[u64; 2]>(at)
            };
            if length == 0 {
                continue;
            }
            let done =
                if write { self.write(descriptor, address, length) } else { self.read(descriptor, address, length) };
            if done < 0 {
                return if total > 0 { total } else { done };
            }
            total += done;
            if (done as u64) < length {
                break;
            }
        }
        total
    }
}
