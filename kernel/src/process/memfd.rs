//! `memfd_create`: a file that lives in memory only, whose pages every shared mapping of it sees (Mesa's lavapipe
//! takes its device memory from one). The pages belong to the file and go with its last descriptor and mapping; they
//! count against the program's memory like GPU buffers. Seals as Linux has them (`fcntl`).

use super::*;
use core::sync::atomic::AtomicUsize;

const EPERM: i64 = -1;
const EBUSY: i64 = -16;
const EFBIG: i64 = -27;
const ENOMEM: i64 = -12;
const ENOSPC: i64 = -28;
const EOPNOTSUPP: i64 = -95;
const MFD_CLOEXEC: u64 = 1;
const MFD_ALLOW_SEALING: u64 = 2;
const SEAL_SEAL: u32 = 1;
const SEAL_SHRINK: u32 = 2;
const SEAL_GROW: u32 = 4;
const SEAL_WRITE: u32 = 8;
const SEAL_FUTURE_WRITE: u32 = 0x10;
const SEALS: u32 = 0x1F;
const PUNCH_HOLE: u64 = 2;
const KEEP_SIZE: u64 = 1;
/// Longest piece one `read` or `write` moves.
const PIECE: u64 = 1 << 24;

#[derive(Default)]
struct Content {
    /// The pages from the start on. They are not given back while the file lives: a mapping may hold them.
    frames: Vec<u64>,
    size: u64,
    seals: u32,
}

/// Inode numbers of memfd files: a counter, above those of the DRM nodes (no address of the kernel).
static INODE: AtomicU64 = AtomicU64::new(0x3E3F_0000_0000);

pub(super) struct MemFd {
    content: Lock<Content>,
    pub inode: u64,
    /// The account the pages count against (`Own::gpu`).
    account: Arc<AtomicU64>,
    /// Mappings that may write (`F_SEAL_WRITE` is refused while there are some).
    writers: AtomicUsize,
}

impl Drop for MemFd {
    fn drop(&mut self) {
        let frames = core::mem::take(&mut self.content.lock().frames);
        self.account.fetch_sub(frames.len() as u64 * PAGE, Ordering::AcqRel);
        for frame in frames {
            // SAFETY: from `alloc_frame`; every mapping holds the file, so none is left
            unsafe { mem::free_frame(frame) }
        }
    }
}

/// What a mapping of the file holds: the file stays while it is mapped.
pub(super) struct MemMapping {
    file: Arc<MemFd>,
    writes: bool,
    pub frames: Vec<u64>,
}

impl MemMapping {
    pub(super) fn file(&self) -> Arc<MemFd> {
        self.file.clone()
    }

    pub(super) fn may_write(&self) -> bool {
        self.writes
    }
}

impl Drop for MemMapping {
    fn drop(&mut self) {
        if self.writes {
            self.file.writers.fetch_sub(1, Ordering::AcqRel);
        }
    }
}

impl MemFd {
    /// An empty file that may be written, mapped and resized, charged to `account` (`/dev/shm`).
    pub(super) fn empty(account: Arc<AtomicU64>) -> Arc<MemFd> {
        let inode = INODE.fetch_add(1, Ordering::Relaxed);
        Arc::new(MemFd { content: Lock::default(), inode, account, writers: AtomicUsize::new(0) })
    }

    /// A file with this content that nobody can change, charged to `account` (the Wayland server's keymap).
    pub(super) fn sealed(content: &[u8], account: Arc<AtomicU64>) -> Option<Arc<MemFd>> {
        let inode = INODE.fetch_add(1, Ordering::Relaxed);
        let file = MemFd { content: Lock::default(), inode, account, writers: AtomicUsize::new(0) };
        let limit = crate::limits::program_memory();
        if file.write_at(0, content, limit) != content.len() as i64 {
            return None;
        }
        file.content.lock().seals = SEALS;
        Some(Arc::new(file))
    }

    pub(super) fn size(&self) -> u64 {
        self.content.lock().size
    }

    /// Room for `size` bytes, charged to the account; `limit` is what the account may hold in all.
    fn reserve(&self, content: &mut Content, size: u64, limit: u64) -> Result<(), i64> {
        if size > 1 << 40 {
            return Err(EFBIG);
        }
        let pages = size.div_ceil(PAGE) as usize;
        let more = pages.saturating_sub(content.frames.len());
        if more == 0 {
            return Ok(());
        }
        let bytes = more as u64 * PAGE;
        if bytes > crate::mem::spare() as u64 || content.frames.try_reserve(more).is_err() {
            return Err(ENOMEM);
        }
        let take = |used: u64| used.checked_add(bytes).filter(|&n| n <= limit);
        if self.account.try_update(Ordering::AcqRel, Ordering::Acquire, take).is_err() {
            return Err(ENOMEM);
        }
        for i in 0..more {
            let Some(frame) = mem::alloc_frame() else {
                self.account.fetch_sub((more - i) as u64 * PAGE, Ordering::AcqRel);
                return Err(ENOSPC);
            };
            content.frames.push(frame);
        }
        Ok(())
    }

    /// Zeros from `from` to `to`, within the pages there are.
    fn clear(content: &Content, from: u64, to: u64) {
        let mut at = from;
        while at < to {
            let Some(&frame) = content.frames.get((at / PAGE) as usize) else { break };
            let n = (PAGE - at % PAGE).min(to - at);
            // SAFETY: a frame of this file, and the piece ends with it
            unsafe { core::ptr::write_bytes(phys::ptr::<u8>(frame).add((at % PAGE) as usize), 0, n as usize) };
            at += n;
        }
    }

    pub(super) fn set_size(&self, size: u64, limit: u64) -> i64 {
        let mut content = self.content.lock();
        let old = content.size;
        if size < old && content.seals & SEAL_SHRINK != 0 || size > old && content.seals & SEAL_GROW != 0 {
            return EPERM;
        }
        if let Err(e) = self.reserve(&mut content, size, limit) {
            return e;
        }
        if size < old {
            Self::clear(&content, size, old);
        }
        content.size = size;
        0
    }

    /// Copies between the file at `at` and `buffer`, at most to the end of the page `at` lies in.
    fn page_piece(content: &Content, at: u64, most: usize) -> Option<(*mut u8, usize)> {
        let &frame = content.frames.get((at / PAGE) as usize)?;
        let n = ((PAGE - at % PAGE) as usize).min(most);
        // SAFETY: within the frame
        Some((unsafe { phys::ptr::<u8>(frame).add((at % PAGE) as usize) }, n))
    }

    pub(super) fn read_at(&self, at: u64, out: &mut [u8]) -> usize {
        let content = self.content.lock();
        let end = content.size.saturating_sub(at).min(out.len() as u64) as usize;
        let mut done = 0;
        while done < end {
            let Some((from, n)) = Self::page_piece(&content, at + done as u64, end - done) else { break };
            // SAFETY: a piece of a frame and a piece of `out` of the same length
            unsafe { core::ptr::copy_nonoverlapping(from, out[done..].as_mut_ptr(), n) };
            done += n;
        }
        done
    }

    pub(super) fn write_at(&self, at: u64, data: &[u8], limit: u64) -> i64 {
        // nothing to write changes nothing, also past the end
        if data.is_empty() {
            return 0;
        }
        let mut content = self.content.lock();
        if content.seals & (SEAL_WRITE | SEAL_FUTURE_WRITE) != 0 {
            return EPERM;
        }
        let Some(end) = at.checked_add(data.len() as u64) else { return EFBIG };
        if end > content.size {
            if content.seals & SEAL_GROW != 0 {
                return EPERM;
            }
            if let Err(e) = self.reserve(&mut content, end, limit) {
                return e;
            }
            content.size = end;
        }
        let mut done = 0;
        while done < data.len() {
            let Some((to, n)) = Self::page_piece(&content, at + done as u64, data.len() - done) else { break };
            // SAFETY: a piece of a frame and a piece of `data` of the same length
            unsafe { core::ptr::copy_nonoverlapping(data[done..].as_ptr(), to, n) };
            done += n;
        }
        done as i64
    }

    /// fallocate: more room, or (punching a hole) zeros. The pages of a hole are kept.
    pub(super) fn allocate(&self, mode: u64, offset: u64, length: u64, limit: u64) -> i64 {
        let Some(end) = offset.checked_add(length).filter(|_| length > 0 && offset <= i64::MAX as u64) else {
            return EINVAL;
        };
        let mut content = self.content.lock();
        match mode {
            0 | KEEP_SIZE => {
                if end > content.size && content.seals & SEAL_GROW != 0 {
                    return EPERM;
                }
                if let Err(e) = self.reserve(&mut content, end, limit) {
                    return e;
                }
                if mode == 0 {
                    content.size = content.size.max(end);
                }
            }
            m if m == PUNCH_HOLE | KEEP_SIZE => {
                if content.seals & (SEAL_WRITE | SEAL_FUTURE_WRITE) != 0 {
                    return EPERM;
                }
                let to = end.min(content.size);
                Self::clear(&content, offset.min(to), to);
            }
            _ => return EOPNOTSUPP,
        }
        0
    }

    /// The frames of `pages` pages from page `first`, for a shared mapping. Pages beyond the end of the file are
    /// refused (Linux would give SIGBUS on access; there is no demand paging here).
    pub(super) fn map(self: &Arc<Self>, first: u64, pages: u64, writes: bool) -> Result<MemMapping, i64> {
        let content = self.content.lock();
        if writes && content.seals & (SEAL_WRITE | SEAL_FUTURE_WRITE) != 0 {
            return Err(EPERM);
        }
        let end = first.checked_add(pages).filter(|&e| e <= content.size.div_ceil(PAGE)).ok_or(EINVAL)?;
        let mut frames = Vec::new();
        frames.try_reserve_exact(pages as usize).map_err(|_| ENOMEM)?;
        frames.extend_from_slice(&content.frames[first as usize..end as usize]);
        if writes {
            self.writers.fetch_add(1, Ordering::AcqRel);
        }
        Ok(MemMapping { file: self.clone(), writes, frames })
    }

    fn add_seals(&self, seals: u64) -> i64 {
        let mut content = self.content.lock();
        let Ok(seals) = u32::try_from(seals) else { return EINVAL };
        if seals & !SEALS != 0 {
            return EINVAL;
        }
        if content.seals & SEAL_SEAL != 0 {
            return EPERM;
        }
        if seals & SEAL_WRITE != 0 && self.writers.load(Ordering::Acquire) != 0 {
            return EBUSY;
        }
        content.seals |= seals;
        0
    }
}

impl Process {
    fn memfd(&mut self, descriptor: u64) -> Option<Arc<MemFd>> {
        match self.special_of(descriptor) {
            Some(fds::Special::Memory(file)) => Some(file),
            _ => None,
        }
    }

    /// read or write of a memfd at the descriptor's position. None: not a memfd.
    pub(super) fn memfd_io(&mut self, descriptor: u64, address: u64, length: u64, write: bool) -> Option<i64> {
        let file = self.memfd(descriptor)?;
        let at = self.file(descriptor)?.at() as u64;
        let done = if write {
            self.memfd_write(&file, address, length, at)
        } else {
            self.memfd_read(&file, address, length, at)
        };
        if done > 0
            && let Some(open) = self.file(descriptor)
        {
            open.set_at((at + done as u64) as usize);
        }
        Some(done)
    }

    /// What the account may hold: the program's memory less the pages it has itself.
    pub(super) fn memfd_limit(&self) -> u64 {
        crate::limits::program_memory().saturating_sub(self.pages.len() as u64 * PAGE)
    }

    pub(super) fn memfd_of(&mut self, descriptor: u64) -> Option<Arc<MemFd>> {
        self.memfd(descriptor)
    }

    /// memfd_create. The name only shows in /proc on Linux; it is checked and not kept.
    pub(super) fn memfd_create(&mut self, name: u64, flags: u64) -> i64 {
        if flags & !(MFD_CLOEXEC | MFD_ALLOW_SEALING) != 0 {
            return EINVAL;
        }
        let mut length = 0;
        loop {
            let at = name.checked_add(length).and_then(|at| self.translate(at, false));
            let Some(at) = at else { return EFAULT };
            // SAFETY: a byte of the program's, just translated
            if unsafe { *(at as *const u8) } == 0 {
                break;
            }
            length += 1;
            if length > 249 {
                return EINVAL;
            }
        }
        let seals = if flags & MFD_ALLOW_SEALING == 0 { SEAL_SEAL } else { 0 };
        let content = Content { seals, ..Content::default() };
        let account = self.own.gpu.clone();
        let inode = INODE.fetch_add(1, Ordering::Relaxed);
        let file = MemFd { content: Lock::new(content), inode, account, writers: AtomicUsize::new(0) };
        let descriptor = self.add_special(fds::Special::Memory(Arc::new(file)));
        self.close_on_exec(descriptor, flags & MFD_CLOEXEC != 0)
    }

    /// F_ADD_SEALS and F_GET_SEALS.
    pub(super) fn memfd_seals(&mut self, descriptor: u64, add: Option<u64>) -> i64 {
        let Some(file) = self.memfd(descriptor) else { return EINVAL };
        match add {
            Some(seals) => file.add_seals(seals),
            None => file.content.lock().seals.into(),
        }
    }

    pub(super) fn fallocate(&mut self, descriptor: u64, mode: u64, offset: u64, length: u64) -> i64 {
        let limit = self.memfd_limit();
        match self.memfd(descriptor) {
            Some(file) => file.allocate(mode, offset, length, limit),
            None => EOPNOTSUPP,
        }
    }

    /// read and pread of a memfd at `offset`; write and pwrite below.
    pub(super) fn memfd_read(&mut self, file: &MemFd, address: u64, length: u64, offset: u64) -> i64 {
        let length = length.min(file.size().saturating_sub(offset)).min(PIECE);
        if !self.accessible(address, length, true) {
            return EFAULT;
        }
        let mut data = Vec::new();
        if data.try_reserve_exact(length as usize).is_err() {
            return ENOMEM;
        }
        data.resize(length as usize, 0);
        let done = file.read_at(offset, &mut data);
        usercopy::write_slice(address, &data[..done]);
        done as i64
    }

    pub(super) fn memfd_write(&mut self, file: &MemFd, address: u64, length: u64, offset: u64) -> i64 {
        let length = length.min(PIECE);
        if !self.accessible(address, length, false) {
            return EFAULT;
        }
        let mut data = Vec::new();
        if data.try_reserve_exact(length as usize).is_err() {
            return ENOMEM;
        }
        data.resize(length as usize, 0);
        usercopy::read_slice(address, &mut data);
        file.write_at(offset, &data, self.memfd_limit())
    }
}
