//! POSIX shared memory (`shm_open` is `open` below `/dev/shm`): named files in memory, of one run as the named
//! sockets are. Nothing is written to a volume; a file is a `memfd` and goes with its name and its last descriptor.

use super::*;
use crate::sync::Lock;

pub(super) const FOLDER: &str = "/dev/shm/";
/// Names of one run.
const NAMES: usize = 32;
const O_CREAT: u64 = 0o100;
const O_EXCL: u64 = 0o200;
const O_TRUNC: u64 = 0o1000;
const O_CLOEXEC: u64 = 0o2000000;

#[derive(Default)]
pub(super) struct Registry(Lock<Vec<(String, Arc<memfd::MemFd>)>>);

impl Registry {
    /// Takes a name away (unlink); false if it was none.
    pub(super) fn remove(&self, path: &str) -> bool {
        let mut names = self.0.lock();
        let before = names.len();
        names.retain(|e| e.0 != path);
        names.len() != before
    }
}

impl Process {
    pub(super) fn open_shm(&mut self, path: &str, flags: u64) -> i64 {
        const ENOENT: i64 = -2;
        const EEXIST: i64 = -17;
        const ENOSPC: i64 = -28;
        let found = self.shared.shm.0.lock().iter().find(|e| e.0 == path).map(|e| e.1.clone());
        let file = match found {
            Some(_) if flags & (O_CREAT | O_EXCL) == O_CREAT | O_EXCL => return EEXIST,
            Some(file) => {
                if flags & O_TRUNC != 0 {
                    let limit = self.memfd_limit();
                    file.set_size(0, limit);
                }
                file
            }
            None if flags & O_CREAT == 0 => return ENOENT,
            None => {
                let file = memfd::MemFd::empty(self.own.gpu.clone());
                let mut names = self.shared.shm.0.lock();
                if names.len() >= NAMES {
                    return ENOSPC;
                }
                names.push((path.into(), file.clone()));
                file
            }
        };
        let descriptor = self.add_special(fds::Special::Memory(file));
        self.close_on_exec(descriptor, flags & O_CLOEXEC != 0)
    }
}
