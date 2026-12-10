//! Where a file lies on the disk, for writing its sectors without touching any file system structure.

use super::open;
use crate::block::Result;
use crate::part::Volume;

/// First sector (of the volume) and sector count of a file whose clusters follow each other.
pub fn contiguous_file(volume: &Volume, path: &str) -> Result<(u64, u64)> {
    let fat = open(volume, false)?.ok_or("not FAT32")?;
    let entry = fat.file_entry(path)?;
    let sectors = entry.size as u64 / 512;
    let wanted = sectors.div_ceil(fat.spc as u64) as usize;
    let chain = fat.chain(entry.cluster, wanted)?;
    if wanted == 0 || chain.len() != wanted || chain.windows(2).any(|pair| pair[1] != pair[0] + 1) {
        return Err("the file is empty or in pieces");
    }
    Ok((fat.cluster_sector(chain[0]), sectors))
}
