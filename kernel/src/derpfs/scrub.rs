//! Secure delete (#70). DerpFS is copy-on-write: a rewrite or a remove leaves the old bytes in the blocks it frees
//! until a later write reuses them. For sensitive files (`derpos.users`, `derpos.conf` and the paths of the setting
//! `Storage.SecureDelete`) that is not good enough, so:
//!
//! - a sensitive file is never stored inline in a tree node, always in its own extent: its bytes then live in
//!   blocks that only its own rewrite or remove frees, never in a leaf that a write of another file copies;
//! - a transaction that wrote or removed a sensitive file erases every block it freed (the old extents, and the old
//!   tree nodes with the file's name and extent pointers) with zeros, AFTER the commit: erasing them before would
//!   destroy the state the newest superblock still describes, and a power cut there would leave a damaged volume.
//!   First one more commit without changes moves the older superblock to the new tree too, so no superblock refers
//!   to the erased blocks; the erase is flushed before the write returns, and the blocks cannot be handed out
//!   again before that (they are still marked used in the area of the older slot until that second commit);
//! - `scrub_free` erases all free space, in bounded steps (the shell's `scrub`, and the duress wipe for DSystem).

use super::*;

/// The files that are always sensitive, in the root of every DerpFS volume.
const ALWAYS: [&str; 2] = ["/derpos.users", "/derpos.conf"];
/// Blocks per write of zeros (256 KiB).
const RUN: u64 = 64;
const NOT_ERASED: &str = "written, but the old copy could not be erased (write it again)";

/// Is `path` (absolute, normalized) a sensitive file or inside a sensitive folder?
pub(super) fn sensitive(path: &str) -> bool {
    let path = path.trim_end_matches('/');
    let under = |p: &str| {
        let p = p.trim_end_matches('/');
        !p.is_empty() && path.starts_with(p) && matches!(path.as_bytes().get(p.len()), None | Some(b'/'))
    };
    ALWAYS.iter().any(|p| under(p)) || crate::settings::secure_paths().iter().any(|p| under(p))
}

impl DerpFs {
    /// Overwrites the block ranges with zeros; cached copies are forgotten. Not flushed.
    fn zero_ranges(&mut self, ranges: &[(u64, u64)]) -> Result<()> {
        let zeros: Vec<u8> = zeroed(RUN as usize * BS)?;
        for &(start, count) in ranges {
            let end = start.checked_add(count).filter(|&e| e <= self.total).ok_or(OUT_OF_RANGE)?;
            let mut b = start;
            while b < end {
                let n = (end - b).min(RUN);
                self.cache_forget(b, n);
                self.write_blocks(b, &zeros[..n as usize * BS])?;
                b += n;
            }
        }
        Ok(())
    }

    /// The commit of a transaction; one that touched a sensitive file erases what it freed (see the top).
    pub(super) fn commit_txn(&mut self) -> Result<()> {
        if !self.secure {
            return self.commit();
        }
        let mut freed: Vec<(u64, u64)> = Vec::new();
        freed.try_reserve_exact(self.pending.len()).map_err(|_| NO_MEMORY)?;
        freed.extend_from_slice(&self.pending);
        self.commit()?;
        // From here the write is done: a failure only means the old copy may still be there.
        self.begin().map_err(|_| NOT_ERASED)?;
        self.commit().map_err(|_| NOT_ERASED)?;
        self.zero_ranges(&freed).map_err(|_| NOT_ERASED)?;
        self.volume.flush().map_err(|_| NOT_ERASED)
    }

    /// Erases the free blocks among `max` blocks from `from` (0: the start; the first step commits once without
    /// changes, so the blocks the last write freed count as free). Returns (next, total): done when they are equal.
    pub(super) fn scrub_free(&mut self, from: u64, max: u64) -> Result<(u64, u64)> {
        if !self.writable {
            return Err("read-only (use: mount <volume> -w)");
        }
        if self.failed {
            return Err("an earlier write failed: remount the volume");
        }
        let mut b = from;
        if b < self.fixed {
            self.begin()?;
            self.commit()?;
            b = self.fixed;
        }
        let end = b.saturating_add(max.max(1)).min(self.total);
        let zeros: Vec<u8> = zeroed(RUN as usize * BS)?;
        while b < end {
            if b & 7 == 0 && b + 8 <= end && self.used_byte(b) == 0xFF {
                b += 8;
                continue;
            }
            if !self.block_free(b) {
                b += 1;
                continue;
            }
            let mut n = 1;
            while n < RUN && b + n < end && self.block_free(b + n) {
                n += 1;
            }
            self.cache_forget(b, n);
            self.write_blocks(b, &zeros[..n as usize * BS])?;
            b += n;
        }
        self.volume.flush()?;
        Ok((b.max(end), self.total))
    }
}

const OUT_OF_RANGE: &str = "damaged DerpFS volume (block out of range)";
