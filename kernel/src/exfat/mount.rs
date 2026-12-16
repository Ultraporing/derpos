//! Mounting: boot region checks and the up-case table.

use super::*;

/// Is the checksum of the main boot region (sectors 0 to 10) right?
fn boot_checksum_ok(volume: &Volume, scale: u64) -> Result<bool> {
    let mut s = [0u8; 512];
    let mut sum = 0u32;
    for lba in 0..11 * scale {
        volume.read(lba, &mut s)?;
        for (i, &b) in s.iter().enumerate() {
            if lba != 0 || !matches!(i, 106 | 107 | 112) {
                sum = checksum32(sum, b);
            }
        }
    }
    for lba in 11 * scale..12 * scale {
        volume.read(lba, &mut s)?;
        if s.chunks_exact(4).any(|w| rd32(w, 0) != sum) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Expands the compressed form: FFFF, n stands for n identity mappings.
fn expand_upcase(raw: &[u8]) -> Vec<u16> {
    let mut table: Vec<u16> = (0..=u16::MAX).collect();
    let mut units = raw.chunks_exact(2).map(|b| rd16(b, 0));
    let mut at = 0usize;
    while at < table.len() {
        match units.next() {
            Some(0xFFFF) => at += units.next().map_or(1, |n| n as usize),
            Some(u) => {
                table[at] = u;
                at += 1;
            }
            None => break,
        }
    }
    table
}

/// Ok(None) means "this is not exFAT".
pub fn mount(volume: &Volume, writable: bool) -> Result<Option<Box<dyn FileSystem>>> {
    let mut s = [0u8; 512];
    volume.read(0, &mut s)?;
    if &s[3..11] != b"EXFAT   " {
        return Ok(None);
    }
    let length = rd64(&s, 72);
    let (fat_offset, fat_length) = (rd32(&s, 80) as u64, rd32(&s, 84) as u64);
    let (heap_offset, clusters, root) = (rd32(&s, 88) as u64, rd32(&s, 92), rd32(&s, 96));
    let (flags, sector_shift, cluster_shift, fats) = (rd16(&s, 106), s[108] as u32, s[109] as u32, s[110] as u64);
    if s[510..] != [0x55, 0xAA]
        || s[11..64].iter().any(|&b| b != 0)
        || s[105] != 1
        || !(9..=12).contains(&sector_shift)
        || cluster_shift > 25 - sector_shift
        || !(1..=2).contains(&fats)
    {
        return Err("damaged or unsupported exFAT volume");
    }
    let scale = 1u64 << (sector_shift - 9);
    let per_cluster = 1u64 << cluster_shift;
    if length.checked_mul(scale).is_none_or(|n| n > volume.sectors)
        || fat_offset < 24
        || heap_offset < fat_offset + fats * fat_length
        || clusters == 0
        || clusters > 0xFFFF_FFF5
        || heap_offset + clusters as u64 * per_cluster > length
        || fat_length * (128 * scale) < clusters as u64 + 2
    {
        return Err("damaged exFAT volume");
    }
    let active = if fats == 2 { (flags & 1) as u64 } else { 0 };
    let mut fs = ExFat {
        volume: volume.clone(),
        writable: false,
        failed: false,
        dirty: false,
        fat_start: (fat_offset + active * fat_length) * scale,
        heap_start: heap_offset * scale,
        cluster_sectors: (per_cluster * scale) as u32,
        clusters,
        root,
        upcase: Vec::new(),
        bitmap: Vec::new(),
        bitmap_clusters: Vec::new(),
        system: Vec::new(),
        free: 0,
        fat_cache: None,
        last: None,
    };

    // The bitmap and the up-case table are described in the root directory.
    let root_dir = fs.root_dir()?;
    let (mut bitmap, mut upcase) = (None, None);
    for e in root_dir.data.chunks_exact(32).take_while(|e| e[0] != 0) {
        let stream = Stream { first: rd32(e, 20), length: rd64(e, 24), valid: rd64(e, 24), contiguous: false };
        match e[0] {
            BITMAP if (e[1] & 1) as u64 == active => bitmap = Some(stream),
            UPCASE => upcase = Some((stream, rd32(e, 4))),
            _ => {}
        }
    }
    let (upcase, expected) = upcase.ok_or("exFAT up-case table missing")?;
    if upcase.length == 0 || upcase.length > 128 * 1024 * 2 {
        return Err("damaged exFAT up-case table");
    }
    let upcase_clusters = fs.stream_clusters(&upcase)?;
    let mut raw = alloc::vec![0u8; (upcase.length as usize).div_ceil(512) * 512];
    fs.read_clusters(&upcase_clusters, &mut raw)?;
    raw.truncate(upcase.length as usize);
    let upcase_ok = raw.iter().fold(0u32, |sum, &b| checksum32(sum, b)) == expected;
    fs.upcase = expand_upcase(&raw);

    if writable {
        if flags & VOLUME_DIRTY != 0 {
            return Err("volume is marked dirty: check it first, or mount read-only");
        }
        if fats != 1 {
            return Err("two FATs (TexFAT): mount read-only");
        }
        if !upcase_ok || !boot_checksum_ok(volume, scale)? {
            return Err("exFAT checksum mismatch: mount read-only");
        }
        let bitmap = bitmap.ok_or("exFAT allocation bitmap missing")?;
        let bytes = (clusters as u64).div_ceil(8);
        if bitmap.length < bytes || bytes > MAX_BITMAP {
            return Err("unsupported exFAT allocation bitmap: mount read-only");
        }
        fs.bitmap_clusters = fs.stream_clusters(&bitmap)?;
        let mut data = alloc::vec![0u8; (bytes as usize).div_ceil(512) * 512];
        fs.read_clusters(&fs.bitmap_clusters, &mut data)?;
        data.truncate(bytes as usize);
        fs.bitmap = data;
        fs.free = (2..clusters + 2).filter(|&c| !fs.used(c)).count() as u32;
        fs.system = root_dir.clusters;
        fs.system.extend_from_slice(&fs.bitmap_clusters);
        fs.system.extend_from_slice(&upcase_clusters);
        if fs.system.iter().any(|&c| !fs.used(c)) {
            return Err("damaged exFAT allocation bitmap: mount read-only");
        }
        fs.writable = true;
    }
    Ok(Some(Box::new(fs)))
}
