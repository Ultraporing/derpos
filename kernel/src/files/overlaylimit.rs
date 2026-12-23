//! How much the write overlay's store may hold (#238), so that a program cannot fill the volume it lies on: the MiB
//! named in the store's file `limit`, else half of the volume but at most 1 GiB, and a number of files and folders.
//! Sizes are the logical ones, so that sparse files cannot pass the limit either.

use super::Files;
use super::route::Spot;
use crate::block::Result;
use crate::fs::Kind;
use crate::sync::Lock;
use alloc::string::String;
use alloc::vec::Vec;

use super::overlay::STORE;
const DEFAULT_LIMIT: u64 = 1 << 30;
const ENTRY_LIMIT: u64 = 16384;

/// What each store holds, as last counted plus everything added since. Removals only show at the next count, which
/// is made before anything is refused.
static USED: Lock<Vec<(String, Used)>> = Lock::new(Vec::new());

#[derive(Clone, Copy, Default)]
struct Used {
    bytes: u64,
    entries: u64,
}

impl Used {
    fn plus(self, bytes: u64, entries: u64) -> Used {
        Used { bytes: self.bytes.saturating_add(bytes), entries: self.entries.saturating_add(entries) }
    }

    fn fits(self, limit: u64) -> bool {
        self.bytes <= limit && self.entries <= ENTRY_LIMIT
    }
}

/// The number of MiB a `limit` file asks for, in bytes.
pub(super) fn parse_limit(text: &[u8]) -> Option<u64> {
    let text = core::str::from_utf8(text).ok()?.trim();
    text.parse::<u64>().ok()?.checked_mul(1 << 20)
}

impl Files {
    fn store_limit(&mut self, store: &str) -> u64 {
        let file = Spot { id: String::from(store), path: alloc::format!("/{STORE}/limit") };
        let Ok(mut fs) = self.fs_on(&file) else { return 0 };
        let asked = match fs.stat(&file.path) {
            Ok(e) if e.size <= 32 => fs.read_file(&file.path).ok().and_then(|data| parse_limit(&data)),
            _ => None,
        };
        let half = fs.space().map(|s| s.total.saturating_mul(s.block) / 2);
        asked.unwrap_or_else(|| half.map_or(DEFAULT_LIMIT, |h| h.min(DEFAULT_LIMIT)))
    }

    /// Everything in the store, counted up to the limit of entries. An unreadable folder counts as full.
    fn count_store(&mut self, store: &str) -> Used {
        let mut used = Used::default();
        let mut folders = alloc::vec![Spot { id: String::from(store), path: alloc::format!("/{STORE}") }];
        while let Some(folder) = folders.pop() {
            let Ok(entries) = self.list_spot(&folder) else { return Used { bytes: u64::MAX, entries: u64::MAX } };
            for entry in super::tree::real(entries) {
                let directory = matches!(entry.kind, Kind::Directory);
                used = used.plus(if directory { 0 } else { entry.size }, 1);
                if used.entries > ENTRY_LIMIT {
                    return used;
                }
                if directory {
                    folders.push(folder.child(&entry.name));
                }
            }
        }
        used
    }

    /// Takes `bytes` and `entries` more for the store on the volume `store`, or refuses.
    pub(super) fn overlay_charge(&mut self, store: &str, bytes: u64, entries: u64) -> Result<()> {
        if bytes == 0 && entries == 0 {
            return Ok(());
        }
        let limit = self.store_limit(store);
        {
            let mut all = USED.lock();
            if let Some((_, used)) = all.iter_mut().find(|u| u.0 == store) {
                let more = used.plus(bytes, entries);
                if more.fits(limit) {
                    *used = more;
                    return Ok(());
                }
            }
        }
        let counted = self.count_store(store);
        let more = counted.plus(bytes, entries);
        let fits = more.fits(limit);
        let mut all = USED.lock();
        all.retain(|u| u.0 != store);
        all.push((String::from(store), if fits { more } else { counted }));
        fits.then_some(()).ok_or("no space left")
    }
}
