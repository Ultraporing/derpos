//! A hibernated Linux keeps its file systems mounted in the image in swap: whatever is written to them now (a replayed
//! journal above all) is corrupted when it resumes. So the swap areas are looked at before an ext4 volume is written.

use super::*;

/// What the hibernation code of the kernel, uswsusp and TuxOnIce write in place of "SWAPSPACE2".
const SIGNATURES: [&[u8]; 4] = [b"S1SUSPEND", b"S2SUSPEND", b"ULSUSPEND", b"LINHIB0001"];
/// Where swap files usually are.
const FILES: [&str; 3] = ["/swapfile", "/swap.img", "/swap/swapfile"];

/// Does the first page of a swap area hold a hibernation image?
fn image_in(page: &[u8; 4096]) -> bool {
    SIGNATURES.iter().any(|s| page[4086..].starts_with(s))
}

fn in_swap_file(volume: &Volume) -> Result<bool> {
    let mut sb = [0u8; 1024];
    volume.read(2, &mut sb)?;
    if rd16(&sb, 0x38) != 0xEF53 {
        return Ok(false);
    }
    let ext = parse(volume, &sb)?;
    let mut page = [0u8; 4096];
    Ok(FILES.iter().any(|path| {
        ext.lookup(path).is_ok_and(|inode| {
            inode.mode & TYPE_MASK == TYPE_FILE && ext.read_range(&inode, 0, &mut page).is_ok() && image_in(&page)
        })
    }))
}

/// Looks at every swap partition, and at the swap files of every ext volume. Swap inside LUKS or LVM, and swap files
/// at other paths or on other file systems, cannot be seen.
pub(super) fn found() -> bool {
    crate::part::scan().iter().any(|volume| {
        let mut page = [0u8; 4096];
        volume.sectors >= 8 && volume.read(0, &mut page).is_ok() && image_in(&page)
            || volume.sectors >= 4 && in_swap_file(volume).unwrap_or(false)
    })
}
