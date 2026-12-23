//! sendfile: copies from an open file to a pipe, a file or the terminal inside the kernel, in pieces, so that no
//! program memory is involved and one call never holds on for long.

use super::*;

/// The most one call copies; a program sees a short count and asks again.
const LIMIT: u64 = 1 << 20;
const PIECE: usize = 64 * 1024;

impl Process {
    /// Up to `length` bytes of the file at `descriptor`, from byte `at`.
    fn bytes_at(&mut self, descriptor: u64, at: u64, length: usize) -> Result<Vec<u8>, i64> {
        let Some(file) = self.file(descriptor) else { return Err(EBADF) };
        if file.dir || file.pipe.is_some() || file.special.is_some() || file.device.is_some() {
            return Err(EINVAL);
        }
        if file.ranged.is_some() {
            let path = file.path.clone();
            return self.ask(Request::ReadAt(path, at, length)).map_err(|_| EIO);
        }
        let from = (at as usize).min(file.data.len());
        Ok(file.data[from..file.data.len().min(from.saturating_add(length))].to_vec())
    }

    /// sendfile(out, in, offset pointer or 0, count).
    pub(super) fn sendfile(&mut self, out: u64, input: u64, offset: u64, count: u64) -> i64 {
        let console = (out == 1 || out == 2) && self.stdio[out as usize].is_none();
        let pipe = self.file(out).and_then(|f| f.pipe.clone());
        if !console && pipe.is_none() && self.file(out).is_none_or(|f| !f.writing || f.special.is_some()) {
            return if self.file(out).is_some() { EINVAL } else { EBADF };
        }
        if self.file(input).is_none_or(|f| f.pipe.is_some() || f.special.is_some()) {
            return if self.file(input).is_some() { EINVAL } else { EBADF };
        }
        let explicit = if offset != 0 {
            let Some(raw) = self.take::<8>(offset) else { return EFAULT };
            let at = i64::from_le_bytes(raw);
            if at < 0 {
                return EINVAL;
            }
            if !self.accessible(offset, 8, true) {
                return EFAULT;
            }
            Some(at as u64)
        } else {
            None
        };
        let mut at = match explicit {
            Some(at) => at,
            None => self.file(input).map_or(0, |f| f.at() as u64),
        };
        let wanted = count.min(LIMIT);
        let mut total = 0u64;
        while total < wanted {
            let piece = ((wanted - total) as usize).min(if console { 4096 } else { PIECE });
            let data = match self.bytes_at(input, at, piece) {
                Ok(data) => data,
                Err(e) => return if total > 0 { total as i64 } else { e },
            };
            if data.is_empty() {
                break;
            }
            let n = data.len() as u64;
            let done = match &pipe {
                Some(end) => match end.target().cloned() {
                    Some(target) => self.put_pipe(&target, data, end.nonblock.load(Ordering::Acquire), true),
                    None => EBADF,
                },
                None => self.write_data(out, data, console),
            };
            if done < 0 {
                if total > 0 {
                    break;
                }
                return done;
            }
            total += done as u64;
            at += done as u64;
            if (done as u64) < n {
                break;
            }
        }
        match explicit {
            Some(_) => {
                self.put(offset, &at.to_le_bytes());
            }
            None => {
                if let Some(file) = self.file(input) {
                    file.set_at(at as usize);
                }
            }
        }
        total as i64
    }
}
