//! What a program holds in the kernel's heap through its own calls: the contents of open files and what its epolls
//! watch. Both count against the memory the program may have (`limits::program_memory`), and growing them fails
//! instead of running the kernel out of memory.

use super::*;
use crate::{limits, mem};

impl Process {
    /// The bytes held now. What several descriptors or processes share is counted once between them.
    fn held(&self) -> usize {
        self.files
            .iter()
            .chain(&self.stdio)
            .flatten()
            .map(|file| match &file.special {
                Some(fds::Special::Epoll(epoll)) => epoll.bytes() / Arc::strong_count(epoll),
                _ => file.data.len() / Arc::strong_count(&file.data),
            })
            .sum::<usize>()
            + sock::flying_bytes()
    }

    /// Whether the kernel may hold `more` bytes for this program.
    pub(super) fn may_hold(&self, more: usize) -> bool {
        more <= mem::spare()
            && (self.pages.len() * PAGE as usize).saturating_add(self.held()).saturating_add(more) as u64
                <= limits::program_memory()
    }

    /// The contents of the open file at `descriptor`, `length` bytes long and this descriptor's own.
    pub(super) fn buffer(&mut self, descriptor: u64, length: usize) -> Result<&mut Vec<u8>, i64> {
        let file = self.file(descriptor).ok_or(EBADF)?;
        let have = file.data.len();
        let private = Arc::get_mut(&mut file.data).is_some();
        let more = if private { length.saturating_sub(have) } else { length };
        if more > 0 && !self.may_hold(more) {
            return Err(ENOMEM);
        }
        let file = self.file(descriptor).ok_or(EBADF)?;
        if !private {
            let mut own = Vec::new();
            own.try_reserve_exact(length).map_err(|_| ENOMEM)?;
            own.extend_from_slice(&file.data[..have.min(length)]);
            file.data = Arc::new(own);
        }
        let data = Arc::get_mut(&mut file.data).ok_or(ENOMEM)?;
        data.try_reserve(length.saturating_sub(data.len())).map_err(|_| ENOMEM)?;
        data.resize(length, 0);
        Ok(data)
    }

    /// Puts `file` into the free slot `free` of the descriptors; returns its number.
    pub(super) fn add_file(&mut self, file: Option<OpenFile>, free: usize) -> i64 {
        // what a copy shares with another descriptor (dup) is charged already
        let contents = file.as_ref().filter(|f| Arc::strong_count(&f.data) == 1).map_or(0, |f| f.data.len());
        if contents > 0 && !self.may_hold(contents) {
            return ENOMEM;
        }
        self.set_inherit(free as u64 + 3, false); // a new handle is private until asked otherwise
        self.cloexec.remove(&(free as u64 + 3));
        if free == self.files.len() {
            self.files.push(file);
        } else {
            self.files[free] = file;
        }
        free as i64 + 3
    }
}
