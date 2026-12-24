//! exfat

use super::*;

pub fn rot32(total: u32, b: u8) -> u32 {
    ((total >> 1) | ((total & 1) << 31)).wrapping_add(b as u32)
}

pub fn make_exfat_disk(path: &Path) {
    let (sectors, spc): (u32, u32) = (65536, 8);
    let (fat_off, fat_len, heap_off): (u32, u32, u32) = (128, 64, 256);
    let clusters = (sectors - heap_off) / spc;
    let mut bs = vec![0u8; 512];
    bs[0..3].copy_from_slice(&[0xeb, 0x76, 0x90]);
    bs[3..11].copy_from_slice(b"EXFAT   ");
    bs[64..72].copy_from_slice(&2048u64.to_le_bytes());
    bs[72..80].copy_from_slice(&(sectors as u64).to_le_bytes());
    for (i, v) in [fat_off, fat_len, heap_off, clusters, 4].iter().enumerate() {
        bs[80 + i * 4..84 + i * 4].copy_from_slice(&v.to_le_bytes());
    }
    bs[100..104].copy_from_slice(&0x12345678u32.to_le_bytes());
    bs[104..106].copy_from_slice(&0x0100u16.to_le_bytes());
    bs[106..108].copy_from_slice(&0u16.to_le_bytes());
    bs[108] = 9;
    bs[109] = (spc.ilog2()) as u8; // bit_length - 1
    bs[110] = 1;
    bs[111] = 0x80;
    bs[510] = 0x55;
    bs[511] = 0xaa;
    let mut region = bs;
    region.extend(vec![0u8; 512 * 10]);
    for i in 1..9 {
        region[i * 512 + 508..i * 512 + 512].copy_from_slice(&[0, 0, 0x55, 0xaa]);
    }
    let mut total = 0u32;
    for (i, &b) in region.iter().enumerate() {
        if i != 106 && i != 107 && i != 112 {
            total = rot32(total, b);
        }
    }
    for _ in 0..128 {
        region.extend(total.to_le_bytes());
    }
    let mut vol = vec![0u8; sectors as usize * 512];
    vol[..region.len()].copy_from_slice(&region);
    vol[12 * 512..12 * 512 + region.len()].copy_from_slice(&region);
    let mut fat = Vec::new();
    for v in [0xFFFFFFF8u32, 0xFFFFFFFF, 0xFFFFFFFF, 0xFFFFFFFF, 0xFFFFFFFF] {
        fat.extend(v.to_le_bytes());
    }
    let fo = fat_off as usize * 512;
    vol[fo..fo + fat.len()].copy_from_slice(&fat);
    let heap = heap_off as usize * 512;
    let cb = spc as usize * 512;
    vol[heap] = 0x07;
    // compressed: the identity up to "a", then a-z fold to A-Z, the identity again
    let folds = [0xFFFFu16, 0x61].into_iter().chain(0x41..=0x5A).chain([0xFFFF, 0xFFFF]);
    let upcase: Vec<u8> = folds.flat_map(u16::to_le_bytes).collect();
    vol[heap + cb..heap + cb + upcase.len()].copy_from_slice(&upcase);
    let mut usum = 0u32;
    for &b in &upcase {
        usum = rot32(usum, b);
    }
    let r = heap + 2 * cb;
    vol[r] = 0x81;
    vol[r + 20..r + 24].copy_from_slice(&2u32.to_le_bytes());
    vol[r + 24..r + 32].copy_from_slice(&(((clusters + 7) / 8) as u64).to_le_bytes());
    vol[r + 32] = 0x82;
    vol[r + 36..r + 40].copy_from_slice(&usum.to_le_bytes());
    vol[r + 52..r + 56].copy_from_slice(&3u32.to_le_bytes());
    vol[r + 56..r + 64].copy_from_slice(&(upcase.len() as u64).to_le_bytes());
    // the volume label entry
    vol[r + 64] = 0x83;
    vol[r + 65] = 9;
    for (i, unit) in "Stick One".encode_utf16().enumerate() {
        vol[r + 66 + i * 2..r + 68 + i * 2].copy_from_slice(&unit.to_le_bytes());
    }
    let mut mbr = vec![0u8; 512];
    mbr[446 + 4] = 0x07;
    mbr[446 + 8..446 + 12].copy_from_slice(&2048u32.to_le_bytes());
    mbr[446 + 12..446 + 16].copy_from_slice(&sectors.to_le_bytes());
    mbr[510] = 0x55;
    mbr[511] = 0xaa;
    let mut out = mbr;
    out.extend(vec![0u8; 2048 * 512 - 512]);
    out.extend(vol);
    if fs::write(path, out).is_err() {
        fatal("cannot write the exFAT image");
    }
}

/// None if the volume is clean, every file's clusters are in the bitmap exactly once and nothing else is.
pub fn exfat_disk_problem(path: &Path) -> Option<String> {
    let all = fs::read(path).ok()?;
    let d = &all[2048 * 512..];
    let cb = 512usize << d[109];
    let fat_off = u32_at(d, 80) as usize;
    let heap_off = u32_at(d, 88) as usize;
    let clusters = u32_at(d, 92) as usize;
    let root = u32_at(d, 96) as usize;
    if u16_at(d, 106) & 2 != 0 {
        return Some("volume still dirty".into());
    }
    let cluster = |c: usize| -> &[u8] {
        let o = (heap_off * 512 + c.wrapping_sub(2) * cb).min(d.len());
        &d[o..(o + cb).min(d.len())]
    };
    let mut used: BTreeSet<usize> = [2, 3, 4].into_iter().collect();
    let mut folders = vec![cluster(root).to_vec()];
    while let Some(raw) = folders.pop() {
        let mut i = 0;
        while i < raw.len() / 32 && raw[i * 32] != 0 {
            if raw[i * 32] != 0x85 {
                i += 1;
                continue;
            }
            let n = raw[i * 32 + 1] as usize + 1;
            let set = &raw[i * 32..((i + n) * 32).min(raw.len())];
            if set.len() < 64 {
                return Some("entry set too short".into());
            }
            let mut s = 0u16;
            for (k, &b) in set.iter().enumerate() {
                if k != 2 && k != 3 {
                    s = ((s >> 1) | ((s & 1) << 15)).wrapping_add(b as u16);
                }
            }
            if s != u16_at(set, 2) {
                return Some(format!("bad checksum of the entry set at {i}"));
            }
            let flags = set[33];
            let valid = u64_at(set, 40);
            let first = u32_at(set, 52) as usize;
            let length = u64_at(set, 56);
            let folder = u16_at(set, 4) & 0x10 != 0;
            let mut inside = Vec::new();
            let mut c = first;
            for _ in 0..length.div_ceil(cb as u64) {
                if used.contains(&c) {
                    return Some(format!("cluster {c} used twice"));
                }
                used.insert(c);
                if folder {
                    inside.extend_from_slice(cluster(c));
                }
                c = if flags & 2 != 0 {
                    c + 1
                } else {
                    match d.get(fat_off * 512 + c * 4..fat_off * 512 + c * 4 + 4) {
                        Some(b) => u32::from_le_bytes(b.try_into().unwrap()) as usize,
                        None => return Some("FAT entry out of range".into()),
                    }
                };
            }
            if (length != 0 && flags & 2 == 0 && c != 0xFFFF_FFFF) || valid > length {
                return Some("damaged chain or valid length".into());
            }
            folders.extend(folder.then_some(inside));
            i += n;
        }
    }
    let bitmap = cluster(2);
    let mut marked = BTreeSet::new();
    for c in 2..clusters + 2 {
        if bitmap.get((c - 2) / 8).map(|b| b >> ((c - 2) % 8) & 1 == 1).unwrap_or(false) {
            marked.insert(c);
        }
    }
    if marked != used {
        return Some("the bitmap differs from the files".into());
    }
    None
}

/// exFAT remembers where the file read last lies. The file is changed between two reads of it (replaced, cut and
/// grown again, removed): what was remembered then points at old clusters, which hold the old or another file.
pub fn exfat_cursor_steps(mount: &str) -> Vec<Step> {
    let mut steps = vec![format!("mount {mount} -w"), "write c1.txt x".into(), "write c2.txt x".into()];
    // grown in turns, a cluster at a time: both files lie in pieces and need the FAT
    for k in 1..4 {
        steps.push(format!("poke c1.txt {} S{k}", 4096 * k));
        steps.push(format!("poke c2.txt {} T{k}", 4096 * k));
    }
    steps.extend(
        [
            "peek c1.txt 8192 2",
            // no write in between: these go on from the remembered place, forward and back
            "peek c1.txt 12288 2",
            "peek c1.txt 4096 2",
            "cp c2.txt c1.txt",
            "peek c1.txt 12288 2",
            "truncate c1.txt 4096",
            "poke c2.txt 16384 T4",
            "poke c2.txt 20480 T5",
            "poke c1.txt 12288 U3",
            "peek c1.txt 12288 2",
            "rm c1.txt",
            "peek c1.txt 12288 2",
        ]
        .map(String::from),
    );
    steps.into_iter().map(Step::C).collect()
}

pub fn exfat_cursor_checks(r: &mut R, o: &Outs) {
    // the twelve steps at the end, after the mount, two writes and six pokes
    let read = |step: usize, line: &str| o[9 + step].contains(line);
    r.check("exFAT: a read in the middle of a fragmented file", read(0, "00002000  53 32 "));
    r.check(
        "exFAT: further reads of a fragmented file, forward and back",
        read(1, "00003000  53 33 ") && read(2, "00001000  53 31 "),
    );
    r.check("exFAT: a read after the file was replaced gets the new one", read(4, "00003000  54 33 "));
    r.check("exFAT: a read after the file was cut and grown gets the new data", read(9, "00003000  55 33 "));
    r.check("exFAT: a read after the file was removed finds none", read(11, "error") && !read(11, "00003000  "));
}
