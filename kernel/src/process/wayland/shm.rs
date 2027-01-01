//! `wl_shm`: pools of shared memory (a `memfd` the client passes) and the buffers in them. Only memfd files are taken:
//! the server reads them with their own size checks, so a client that cuts its file short harms nobody.

use super::conn::{Conn, Object};
use super::globals::unknown;
use super::wire::{self, Args, Fault};
use super::*;

/// The largest side of a buffer, as of a window.
pub const MAX_SIDE: i32 = 4096;
const MAX_POOL: i32 = 1 << 30;
const INVALID_FORMAT: u32 = 0;
const INVALID_STRIDE: u32 = 1;
const INVALID_FD: u32 = 2;

#[derive(Clone)]
pub struct Pool {
    memory: Arc<memfd::MemFd>,
    size: i32,
}

/// A picture in a pool, checked to lie in it.
#[derive(Clone)]
pub struct Buffer {
    memory: Arc<memfd::MemFd>,
    offset: u64,
    pub width: i32,
    pub height: i32,
    stride: u64,
    /// XRGB8888: the top byte is not alpha.
    pub opaque: bool,
}

impl Buffer {
    /// Reads the pixels of row `y` from column `x` on into `out`; what the file no longer holds stays as it is.
    pub fn row(&self, x: i32, y: i32, out: &mut [u32]) {
        if x < 0 || y < 0 || x >= self.width || y >= self.height {
            return;
        }
        let count = out.len().min((self.width - x) as usize);
        // SAFETY: the same memory seen as bytes
        let bytes = unsafe { core::slice::from_raw_parts_mut(out.as_mut_ptr().cast::<u8>(), count * 4) };
        self.memory.read_at(self.offset + y as u64 * self.stride + x as u64 * 4, bytes);
    }
}

impl Conn {
    pub(super) fn shm(&mut self, id: u32, opcode: u16, args: &mut Args) -> Result<(), Fault> {
        if opcode != 0 {
            return Err(unknown(id));
        }
        let (new, size) = (args.uint()?, args.int()?);
        let file = self.descriptor(id)?;
        let Some(fds::Special::Memory(memory)) = &file.special else {
            return Err(wire::fault(id, INVALID_FD, "pool is not shared memory"));
        };
        if !(1..=MAX_POOL).contains(&size) {
            return Err(wire::fault(id, INVALID_STRIDE, "bad pool size"));
        }
        let memory = memory.clone();
        self.add(new, Object::Pool(Pool { memory, size }))
    }

    pub(super) fn pool(&mut self, id: u32, opcode: u16, args: &mut Args) -> Result<(), Fault> {
        let Some(Object::Pool(pool)) = self.objects.get_mut(&id) else { return Err(unknown(id)) };
        match opcode {
            0 => {
                let pool = pool.clone();
                let new = args.uint()?;
                let (offset, width, height, stride) = (args.int()?, args.int()?, args.int()?, args.int()?);
                let format = args.uint()?;
                if format > 1 {
                    return Err(wire::fault(id, INVALID_FORMAT, "unknown pixel format"));
                }
                let side = 1..=MAX_SIDE;
                let fits = offset >= 0
                    && side.contains(&width)
                    && side.contains(&height)
                    && stride >= width * 4
                    && i64::from(offset) + i64::from(stride) * i64::from(height) <= i64::from(pool.size);
                if !fits {
                    return Err(wire::fault(id, INVALID_STRIDE, "buffer outside its pool"));
                }
                let buffer = Buffer {
                    memory: pool.memory,
                    offset: offset as u64,
                    width,
                    height,
                    stride: stride as u64,
                    opaque: format == 1,
                };
                self.add(new, Object::Buffer(buffer))
            }
            1 => {
                self.remove(id);
                Ok(())
            }
            2 => {
                let size = args.int()?;
                if size < pool.size || size > MAX_POOL {
                    return Err(wire::fault(id, INVALID_FD, "a pool only grows"));
                }
                pool.size = size;
                Ok(())
            }
            _ => Err(unknown(id)),
        }
    }
}
