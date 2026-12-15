//! $LogFile: after a crash or a pulled plug it holds changes that are not on the disk yet, while the volume's dirty
//! flag may well be clear. Writing over such a volume would be undone, or worse, by Windows replaying the log.

const RESTART_VOLUME_IS_CLEAN: u16 = 2;
const NO_CLIENT: u16 = 0xFFFF;

/// The log sequence number and the verdict of the restart page at `at`; `None` if there is no restart page.
fn restart_page(log: &[u8], at: usize) -> Option<(u64, bool)> {
    let page = log.get(at..)?;
    if !matches!(page.get(..4)?, b"RSTR" | b"CHKD") {
        return None;
    }
    let u16_at = |o: usize| Some(u16::from_le_bytes(page.get(o..o + 2)?.try_into().ok()?));
    // the restart area lies well before the first sector's end, so the update sequence does not touch it
    let area = u16_at(0x18)? as usize;
    if area > 480 {
        return None;
    }
    let lsn = u64::from_le_bytes(page.get(area..area + 8)?.try_into().ok()?);
    Some((lsn, u16_at(area + 12)? == NO_CLIENT || u16_at(area + 14)? & RESTART_VOLUME_IS_CLEAN != 0))
}

/// Whether the start of $LogFile (both restart pages) says that nothing is left to replay.
pub fn clean(log: &[u8]) -> bool {
    if log.starts_with(&[0xFF; 4]) {
        return true; // emptied: chkdsk and ntfs-3g leave it like this
    }
    let second = log.get(0x10..0x14).and_then(|b| Some(u32::from_le_bytes(b.try_into().ok()?) as usize));
    let second = second.filter(|s| s.is_power_of_two() && (512..=4096).contains(s)).unwrap_or(4096);
    // the newer of the two decides
    let pages = [restart_page(log, 0), restart_page(log, second)];
    pages.into_iter().flatten().max_by_key(|p| p.0).is_some_and(|p| p.1)
}

pub fn selftest() -> bool {
    let page = |lsn: u64, client: u16, flags: u16| {
        let mut p = alloc::vec![0u8; 4096];
        p[..4].copy_from_slice(b"RSTR");
        p[0x10..0x14].copy_from_slice(&4096u32.to_le_bytes());
        p[0x18..0x1A].copy_from_slice(&0x30u16.to_le_bytes());
        p[0x30..0x38].copy_from_slice(&lsn.to_le_bytes());
        p[0x3C..0x3E].copy_from_slice(&client.to_le_bytes());
        p[0x3E..0x40].copy_from_slice(&flags.to_le_bytes());
        p
    };
    let log = |a: alloc::vec::Vec<u8>, b: alloc::vec::Vec<u8>| [a, b].concat();
    clean(&[0xFF; 8192])
        && clean(&log(page(5, 0, 2), page(4, 0, 0)))
        && clean(&log(page(5, NO_CLIENT, 0), page(4, 0, 0)))
        // unfinished, also when only the older page was clean
        && !clean(&log(page(5, 0, 0), page(4, 0, 2)))
        && !clean(&log(page(4, 0, 2), page(5, 0, 0)))
        && !clean(&[0; 8192])
        && !clean(b"RSTR")
}
