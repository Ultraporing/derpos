//! The memory of another program of the run: `/proc/<pid>/mem` and `maps`, `process_vm_readv` and `writev`. `mem`
//! and the calls ask for what attaching with `ptrace` asks for (or for being its tracer); `maps`, as on Linux, only
//! for a program that is dumpable. The bytes go through a buffer of the kernel's, so that no program's lock is held
//! while the other's is taken.

use super::*;
use alloc::format;
use alloc::sync::Weak;

const EPERM: i64 = -1;
const ESRCH: i64 = -3;
const EACCES: i64 = -13;
const EIO: i64 = -5;
const CHUNK: usize = 16 * PAGE as usize;
/// The most one call moves (Linux's `MAX_RW_COUNT`).
const MOST: u64 = 0x7FFF_F000;
const IOV_MAX: u64 = 1024;
/// The longest `maps` that is made.
const MAPS_LIMIT: usize = 1 << 20;

/// An open `/proc/<pid>/mem`.
pub(super) struct ProcMem {
    pid: u32,
    own: Weak<Own>,
    image: u32, // the program it was opened on: after `execve` there is nothing left of it
    at: AtomicU64,
    writable: bool,
}

impl Process {
    /// May this program read and write the memory of `own`, the program `pid`?
    fn may_reach(&self, pid: u32, own: &Arc<Own>) -> bool {
        if Arc::ptr_eq(own, &self.own) {
            return true;
        }
        if own.windows.load(Ordering::Acquire) || own.undumpable.load(Ordering::Acquire) {
            return false;
        }
        let traced = self.shared.trace.lock().iter().any(|t| t.pid == pid && t.state.lock().tracer == self.id);
        traced || self.may_trace(pid, own)
    }

    /// The program that `pid` (a process or a thread) names.
    fn memory_owner(&self, pid: i64) -> Option<(u32, Arc<Own>)> {
        let tid = u32::try_from(pid).ok()?;
        let table = self.shared.table.lock();
        let found = table.iter().find(|(id, _)| *id == tid);
        let found = found.or_else(|| table.iter().find(|(_, own)| own.targets.send(tid, 0)));
        found.map(|(id, own)| (*id, own.clone()))
    }

    /// Runs `act` on the program of `own` under its lock, which keeps its map as it is. The caller holds this
    /// program's lock, which is given up meanwhile: what the caller knew of its own memory is to be checked again.
    /// `image` is `own.images` from before the caller looked whether it may: `execve`, which also changes what may,
    /// runs under the lock, so another program is only reached if it is still the same and may still be.
    fn with_program<R>(&mut self, own: &Arc<Own>, image: u32, act: impl FnOnce(&mut Process) -> R) -> Result<R, i64> {
        if Arc::ptr_eq(own, &self.own) {
            return Ok(act(self));
        }
        self.own.unlock();
        own.lock();
        let address = own.address.load(Ordering::Acquire);
        let same = own.images.load(Ordering::Acquire) == image
            && !own.windows.load(Ordering::Acquire)
            && !own.undumpable.load(Ordering::Acquire);
        let there = same && address != 0 && !own.ended.load(Ordering::Acquire);
        // SAFETY: the program has not ended and its lock is held: the process is there (it is freed only after its
        // address was taken away under this lock, `sweep`), and no call of its changes its map. It is another one
        // than `self`.
        let result = there.then(|| act(unsafe { &mut *(address as *mut Process) }));
        own.unlock();
        self.own.lock();
        result.ok_or(ESRCH)
    }

    /// Copies what is there from `buffer` or into it, a page at a time: how much.
    fn copy_part(target: &mut Process, address: u64, buffer: &mut [u8], write: bool, force: bool) -> usize {
        let mut done = 0;
        while done < buffer.len() {
            let Some(at) = address.checked_add(done as u64) else { break };
            let length = (buffer.len() - done).min((PAGE - at % PAGE) as usize);
            if !Self::trace_copy(target, at, &mut buffer[done..done + length], write, force) {
                break;
            }
            done += length;
        }
        done
    }

    /// Moves up to `length` bytes between this program's memory at `local` and `own`'s at `remote`: how many, or
    /// why none (`absent` where the other one's memory is not there).
    fn exchange(
        &mut self,
        (own, image, force): (&Arc<Own>, u32, bool),
        (local, remote, length): (u64, u64, u64),
        write: bool,
        absent: i64,
    ) -> Result<u64, i64> {
        let mut buffer = Vec::new();
        buffer.resize((length as usize).min(CHUNK), 0u8);
        let mut done = 0;
        while done < length {
            let part = (length - done).min(CHUNK as u64) as usize;
            let chunk = &mut buffer[..part];
            let (Some(mine), Some(theirs)) = (local.checked_add(done), remote.checked_add(done)) else { break };
            if write {
                if !self.accessible(mine, part as u64, false) {
                    return if done > 0 { Ok(done) } else { Err(EFAULT) };
                }
                usercopy::read_slice(mine, chunk);
            }
            let copy = |target: &mut Process| Self::copy_part(target, theirs, chunk, write, force);
            let moved = match self.with_program(own, image, copy) {
                Ok(moved) => moved,
                Err(e) => return if done > 0 { Ok(done) } else { Err(e) },
            };
            // only now: the other threads of this program could have unmapped it meanwhile
            if !write && moved > 0 && self.put(mine, &chunk[..moved]) != 0 {
                return if done > 0 { Ok(done) } else { Err(EFAULT) };
            }
            done += moved as u64;
            if moved < part {
                return if done > 0 { Ok(done) } else { Err(absent) };
            }
        }
        Ok(done)
    }

    /// The `(address, length)` pairs of an `iovec` array of a 64 or 32 bit program.
    fn iovecs(&mut self, at: u64, count: u64, narrow: bool) -> Result<Vec<(u64, u64)>, i64> {
        if count > IOV_MAX {
            return Err(EINVAL);
        }
        let width = if narrow { 8 } else { 16 };
        let mut raw = Vec::new();
        raw.resize((count * width) as usize, 0u8);
        if count > 0 {
            if !self.accessible(at, count * width, false) {
                return Err(EFAULT);
            }
            usercopy::read_slice(at, &mut raw);
        }
        let number = |bytes: &[u8]| bytes.iter().rev().fold(0u64, |n, &b| n << 8 | u64::from(b));
        let pairs = raw.chunks_exact(width as usize).map(|v| v.split_at(v.len() / 2));
        let pairs: Vec<(u64, u64)> = pairs.map(|(base, length)| (number(base), number(length))).collect();
        let long = |l: u64| l > if narrow { i32::MAX as u64 } else { i64::MAX as u64 };
        if pairs.iter().any(|p| long(p.1)) {
            return Err(EINVAL);
        }
        Ok(pairs)
    }

    /// `process_vm_readv` and `writev`: `a` is pid, local vector and count, remote vector and count, flags.
    /// The local addresses of a 32 bit program are its own, as are the other program's.
    pub(super) fn vm_transfer(&mut self, a: [u64; 6], write: bool, narrow: bool) -> i64 {
        let [pid, local, local_count, remote, remote_count, flags] = a;
        if flags != 0 {
            return EINVAL;
        }
        let shift = if narrow { BASE } else { 0 };
        let locals = match self.iovecs(local, local_count, narrow) {
            Ok(v) => v,
            Err(e) => return e,
        };
        let remotes = match self.iovecs(remote, remote_count, narrow) {
            Ok(v) => v,
            Err(e) => return e,
        };
        let Some((id, own)) = self.memory_owner(pid as u32 as i32 as i64) else { return ESRCH };
        let image = own.images.load(Ordering::Acquire); // before asking (`with_program`)
        if !self.may_reach(id, &own) {
            return EPERM;
        }
        let (mut here, mut there) = (locals.into_iter(), remotes.into_iter());
        let (mut to, mut from) = ((0u64, 0u64), (0u64, 0u64));
        let mut done = 0;
        while done < MOST {
            if to.1 == 0 {
                let Some(next) = here.next() else { break };
                to = (next.0.wrapping_add(shift), next.1);
                continue;
            }
            if from.1 == 0 {
                let Some(next) = there.next() else { break };
                from = next;
                continue;
            }
            let length = to.1.min(from.1).min(MOST - done);
            let moved = match self.exchange((&own, image, false), (to.0, from.0, length), write, EFAULT) {
                Ok(moved) => moved,
                Err(e) => return if done > 0 { done as i64 } else { e },
            };
            done += moved;
            (to, from) = ((to.0.wrapping_add(moved), to.1 - moved), (from.0.wrapping_add(moved), from.1 - moved));
            if moved < length {
                break;
            }
        }
        done as i64
    }

    /// Opens `/proc/<pid>/mem` or `maps`; None for every other path.
    pub(super) fn open_memory(&mut self, path: &str, flags: u64, free: usize) -> Option<i64> {
        let named = self.of_thread(path);
        let (process, name) = named.strip_prefix("/proc/")?.split_once('/')?;
        if !matches!(name, "mem" | "maps") {
            return None;
        }
        let pid = if process == "self" { Some(self.id) } else { process.parse().ok() };
        let Some((id, own)) = pid.and_then(|p| self.memory_owner(p.into())) else { return Some(ENOENT) };
        let writing = flags & 3 != 0;
        Some(if name == "mem" {
            let image = own.images.load(Ordering::Acquire);
            if !self.may_reach(id, &own) {
                return Some(EACCES);
            }
            let own = Arc::downgrade(&own);
            let mem = ProcMem { pid: id, own, image, at: AtomicU64::new(0), writable: writing };
            let descriptor = self.add_special(fds::Special::Mem(Arc::new(mem)));
            if descriptor >= 0 && flags & O_CLOEXEC != 0 {
                self.cloexec.insert(descriptor as u64);
            }
            descriptor
        } else {
            let image = own.images.load(Ordering::Acquire);
            let other = !Arc::ptr_eq(&own, &self.own);
            let hidden = own.undumpable.load(Ordering::Acquire) || own.windows.load(Ordering::Acquire);
            if writing || other && hidden {
                return Some(EACCES);
            }
            let Ok(text) = self.with_program(&own, image, |target| target.maps_text()) else { return Some(EACCES) };
            let file = OpenFile {
                pipe: None,
                device: None,
                path: path.into(),
                data: Arc::new(text),
                at: Arc::default(),
                writing: false,
                dir: false,
                ranged: None,
                special: None,
            };
            self.add_file(Some(file), free)
        })
    }

    /// The program's mappings as `/proc/<pid>/maps` lists them, with its own addresses.
    fn maps_text(&mut self) -> Vec<u8> {
        let shift = if self.compat_root != 0 { BASE } else { 0 };
        let mut regions: Vec<(u64, u64, u64)> = Vec::new(); // start, end, the bits that show
        let mut add = |page: u64, entry: u64| {
            let shown = entry & (WRITABLE | NO_EXECUTE | NONE | ALIAS);
            match regions.last_mut() {
                Some(last) if last.1 == page && last.2 == shown => last.1 += PAGE,
                _ => regions.push((page, page + PAGE, shown)),
            }
        };
        let tables = [(LOW_START, LOW_END, self.low), (BASE, END, true)];
        for (from, to, used) in tables {
            if used {
                walk(self.root, 39, 0, (from, to), &mut add);
            }
        }
        let exe = self.exe.clone();
        let mut out = Vec::new();
        for (start, end, bits) in regions {
            if !self.user_address(start) || out.len() > MAPS_LIMIT {
                continue;
            }
            let right = |yes: bool, c: char| if yes && bits & NONE == 0 { c } else { '-' };
            let name = if start >= STACK_TOP - STACK_SIZE && end <= END {
                "[stack]"
            } else if start >= BRK_BASE && start < self.brk {
                "[heap]"
            } else if start >= IMAGE && start < BRK_BASE {
                exe.as_str()
            } else {
                ""
            };
            let line = format!(
                "{:08x}-{:08x} {}{}{}{} 00000000 00:00 0 {:>20}{name}\n",
                start.wrapping_sub(shift),
                end.wrapping_sub(shift),
                right(true, 'r'),
                right(bits & WRITABLE != 0, 'w'),
                right(bits & NO_EXECUTE == 0, 'x'),
                if bits & ALIAS != 0 { 's' } else { 'p' },
                ""
            );
            out.extend_from_slice(line.as_bytes());
        }
        out
    }

    /// read and pread on `/proc/<pid>/mem`; write and pwrite with `write`. `offset` None: at the file's position.
    pub(super) fn mem_io(&mut self, mem: &ProcMem, address: u64, length: u64, offset: Option<u64>, write: bool) -> i64 {
        if write && !mem.writable {
            return EBADF;
        }
        let at = offset.unwrap_or_else(|| mem.at.load(Ordering::Acquire));
        let Some(own) = mem.own.upgrade() else { return 0 };
        if own.images.load(Ordering::Acquire) != mem.image || own.ended.load(Ordering::Acquire) {
            return 0;
        }
        if !self.may_reach(mem.pid, &own) {
            return EIO;
        }
        match self.exchange((&own, mem.image, true), (address, at, length.min(MOST)), write, EIO) {
            Ok(done) => {
                if offset.is_none() {
                    mem.at.store(at.wrapping_add(done), Ordering::Release);
                }
                done as i64
            }
            Err(_) if own.images.load(Ordering::Acquire) != mem.image => 0,
            Err(e) => e,
        }
    }
}

impl ProcMem {
    pub(super) fn seek(&self, offset: u64, whence: u64) -> i64 {
        let base = match whence {
            0 => 0,
            1 => self.at.load(Ordering::Acquire),
            _ => return EINVAL,
        };
        let at = base.wrapping_add(offset);
        self.at.store(at, Ordering::Release);
        at as i64
    }
}

/// Calls `leaf` for every mapped page of `[from, to)` below the table `table`, whose entries are for `1 << shift`
/// bytes from `start` on. A program's tables have no huge pages.
fn walk(table: u64, shift: u32, start: u64, range: (u64, u64), leaf: &mut impl FnMut(u64, u64)) {
    for index in 0..512u64 {
        let mut at = start + (index << shift);
        if at >= 1 << 47 {
            break;
        }
        if at + (1 << shift) <= range.0 || at >= range.1 {
            continue;
        }
        // SAFETY: a table of a program whose lock is held, seen through the physical map
        let entry = unsafe { *phys::ptr::<u64>(table).add(index as usize) };
        if shift > 12 {
            if entry & PRESENT != 0 && entry & HUGE == 0 {
                walk(entry & ADDRESS, shift - 9, at, range, leaf);
            }
        } else if entry & ADDRESS != 0 && entry & RETIRED == 0 {
            at &= !(PAGE - 1);
            leaf(at, entry);
        }
    }
}
