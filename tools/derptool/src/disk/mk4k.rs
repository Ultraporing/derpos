//! Converts a 512-byte-sector GPT test image into one for a disk with 4096-byte sectors (port of tools/mk4k.py).
//!
//!     derptool mk4k in.img out.img
//!
//! The partitions keep their byte positions; only the partition table is rewritten.

use super::common::*;

fn header(
    disk_guid: &[u8; 16],
    tab_crc: u32,
    current: u64,
    other: u64,
    first_usable: u64,
    last_usable: u64,
    table_lba: u64,
) -> [u8; 92] {
    GptHeader {
        current,
        backup: other,
        first_usable,
        last_usable,
        disk_guid: *disk_guid,
        table_lba,
        entries_crc: tab_crc,
    }
    .bytes()
}

pub fn run(args: &[String]) -> R<i32> {
    if args.len() != 2 {
        return Err("Converts a 512-byte-sector GPT test image into one for a disk with 4096-byte sectors.\n\n    derptool mk4k in.img out.img".into());
    }
    let src = read_file(&args[0])?;
    if src.len() < 1024 || &src[512..520] != b"EFI PART" {
        return Err("not a GPT image".into());
    }
    let count = g32(&src, 512 + 80) as usize;
    let size = g32(&src, 512 + 84) as usize;
    if size != 128 || count > 128 || 1024 + count * size > src.len() {
        return Err("unsupported partition table geometry".into());
    }
    let table = &src[1024..1024 + count * size];
    let mut entries: Vec<(Vec<u8>, u64, u64, Vec<u8>)> = Vec::new();
    for i in 0..count {
        let e = &table[i * size..(i + 1) * size];
        if e[..16] != [0u8; 16] {
            let first = g64(e, 32);
            let last = g64(e, 40);
            entries.push((e[..32].to_vec(), first * 512 / 4096, (last + 1) * 512 / 4096 - 1, e[48..].to_vec()));
        }
    }
    let total = (src.len() / 4096) as u64;
    let mut tab = vec![0u8; 128 * 128];
    for (i, (head, first, last, tail)) in entries.iter().enumerate() {
        let mut e = head.clone();
        e.extend_from_slice(&first.to_le_bytes());
        e.extend_from_slice(&last.to_le_bytes());
        e.extend_from_slice(tail);
        put(&mut tab, i * 128, &e);
    }
    let disk_guid: [u8; 16] = src[512 + 56..512 + 72].try_into().unwrap();
    let tcrc = crc32(&tab);

    let mut out = vec![0u8; total as usize * 4096];
    let mut mbr = [0u8; 512];
    protective_mbr(&mut mbr, (total - 1).min(0xFFFF_FFFF) as u32);
    put(&mut out, 0, &mbr);
    put(&mut out, 4096, &header(&disk_guid, tcrc, 1, total - 1, 34, total - 34, 2));
    put(&mut out, 8192, &tab);
    for (_, first, last, _) in &entries {
        let (a, b) = (*first as usize * 4096, (*last as usize + 1) * 4096);
        if b > src.len() || b > out.len() {
            return Err("partition outside the image".into());
        }
        out[a..b].copy_from_slice(&src[a..b]);
    }
    let backup_table = (total as usize - 33) * 4096;
    put(&mut out, backup_table, &tab);
    put(&mut out, (total as usize - 1) * 4096, &header(&disk_guid, tcrc, total - 1, 1, 34, total - 34, total - 33));
    io(std::fs::write(&args[1], &out)).map_err(|e| format!("{}: {e}", args[1]))?;
    Ok(0)
}
