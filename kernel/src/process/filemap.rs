//! The file behind a mapping (`mmap` in `space.rs`): what is copied into the new pages.

use super::*;

/// How much of a file a mapping reads at once.
const MAP_PIECE: u64 = 1 << 20;

/// What a file mapping copies from.
pub(super) enum Source {
    Held(Arc<Vec<u8>>),
    Volume(String, u64),
}

impl Process {
    pub(super) fn mapped_source(&mut self, descriptor: u64) -> Result<Source, i64> {
        if let Some(file) = self.memfd_of(descriptor) {
            let mut data = Vec::new();
            data.try_reserve_exact(file.size() as usize).map_err(|_| ENOMEM)?;
            data.resize(file.size() as usize, 0);
            file.read_at(0, &mut data);
            return Ok(Source::Held(Arc::new(data)));
        }
        let Some(file) = self.file(descriptor).filter(|f| !f.dir && f.pipe.is_none()) else { return Err(EBADF) };
        Ok(match file.size() {
            Some(size) => Source::Volume(file.path.clone(), size),
            None => Source::Held(file.data.clone()),
        })
    }

    /// Copies up to `length` bytes of the file, from `offset`, to the new pages at `start`: no further than the file
    /// reaches, and a file on the volume a piece at a time, so that the kernel never holds more than one of them.
    pub(super) fn copy_file_in(&mut self, start: u64, source: Source, offset: u64, length: u64) -> Result<(), i64> {
        match source {
            Source::Held(data) => {
                let from = offset.min(data.len() as u64) as usize;
                self.poke(start, &data[from..data.len().min(from.saturating_add(length as usize))]);
            }
            Source::Volume(path, size) => {
                let length = length.min(size.saturating_sub(offset));
                let mut done = 0;
                while done < length {
                    let piece = (length - done).min(MAP_PIECE) as usize;
                    let bytes = self.ask(Request::ReadAt(path.clone(), offset + done, piece)).map_err(|_| EIO)?;
                    self.poke(start + done, &bytes);
                    if bytes.len() < piece {
                        break; // the file got shorter: zeros from there on
                    }
                    // only a program that ends gives up: what is not copied must not pass for zeros of the file, and
                    // `mmap` is not a call that a signal handler interrupts
                    if self.shared.kill.load(Ordering::Acquire) || self.own.exiting.load(Ordering::Acquire) {
                        return Err(EINTR);
                    }
                    done += piece as u64;
                }
            }
        }
        Ok(())
    }
}
