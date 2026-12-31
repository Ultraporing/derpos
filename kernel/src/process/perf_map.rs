//! `mmap` of a performance event: the control page (which also gives RDPMC) and the data pages of its ring buffer.

use super::perf::PerfFd;
use super::*;
use crate::task::Ring;

const EPERM: i64 = -1;
/// Mappings and buffer pages one process may hold (`perf_event_mlock_kb`, more generous).
const MAPPINGS_KEPT: usize = 64;
const PAGES_KEPT: usize = 2048 + MAPPINGS_KEPT;
/// Data pages of one buffer.
const LARGEST: u64 = 1024;

impl Process {
    /// mmap of an event: `1 + 2^n` pages; mapped read only the buffer overwrites what was not read.
    pub(super) fn perf_mmap(&mut self, perf: Arc<PerfFd>, length: u64, protection: u64, offset: u64) -> i64 {
        let pages = length.div_ceil(PAGE);
        let data = pages.wrapping_sub(1);
        let bad = offset != 0 || pages == 0 || data > LARGEST || data != 0 && !data.is_power_of_two();
        if bad || perf.event.spec.inherit {
            return EINVAL;
        }
        let existing = perf.event.ring.lock().clone();
        // a buffer that was redirected to is not this event's to map
        let own = existing.as_ref().filter(|r| r.frames()[0] == perf.event.page.load(Ordering::Acquire));
        let ring = match own {
            Some(ring) if ring.frames().len() as u64 != pages => return EINVAL,
            Some(ring) => ring.clone(),
            None if existing.is_some() => return EINVAL,
            None => {
                let held: usize = self.perf_mapped.iter().map(|(_, ring)| ring.frames().len()).sum();
                if self.perf_mapped.len() >= MAPPINGS_KEPT || held + pages as usize > PAGES_KEPT {
                    return EPERM;
                }
                let Some(ring) = Ring::new(data, protection & 2 == 0) else { return ENOMEM };
                let ring = Arc::new(ring);
                perf.event.page.store(ring.frames()[0], Ordering::Release);
                *perf.event.ring.lock() = Some(ring.clone());
                ring
            }
        };
        if self.perf_mapped.len() >= MAPPINGS_KEPT {
            return ENOMEM;
        }
        // the frames are the buffer's: kept until the process is gone, however the mapping goes
        self.perf_mapped.push((perf.clone(), ring.clone()));
        let Some(start) = self.map_shared(ring.frames(), protection & 2 != 0) else { return ENOMEM };
        self.perf_settle(&perf); // the page says what holds now
        start as i64
    }
}
