//! derptool sparse <image> <out.sparse> / derptool unsparse <in.sparse> <image>: a disk image that is mostly zero
//! bytes stored as its non-zero 512-byte sectors only, so that test volumes of 100 MiB fit into the repository in a
//! few KiB (tools/fixtures/bitlocker). The regress expands them with `expand`.
//!
//! Format (little endian): "DSPARSE1", u64 image size in bytes, then runs until the end of the file: u64 first
//! sector, u32 number of sectors, the sectors' bytes. Runs are in rising order and do not overlap.

use std::fs;

const MAGIC: &[u8; 8] = b"DSPARSE1";
const SECTOR: usize = 512;

pub fn run(tool: &str, args: &[String]) -> i32 {
    if args.len() != 2 {
        eprintln!("usage: derptool {tool} <from> <to>");
        return 2;
    }
    let result = fs::read(&args[0]).map_err(|e| e.to_string()).and_then(|data| {
        let out = if tool == "sparse" { pack(&data) } else { expand(&data)? };
        fs::write(&args[1], out).map_err(|e| e.to_string())
    });
    match result {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("{tool}: {e}");
            1
        }
    }
}

/// The sparse form of `image` (its length need not be a multiple of 512: the last sector is padded on expanding).
pub fn pack(image: &[u8]) -> Vec<u8> {
    let mut out = MAGIC.to_vec();
    out.extend((image.len() as u64).to_le_bytes());
    let used = |n: usize| image[n * SECTOR..((n + 1) * SECTOR).min(image.len())].iter().any(|&b| b != 0);
    let sectors = image.len().div_ceil(SECTOR);
    let mut n = 0;
    while n < sectors {
        if !used(n) {
            n += 1;
            continue;
        }
        let first = n;
        while n < sectors && used(n) {
            n += 1;
        }
        out.extend((first as u64).to_le_bytes());
        out.extend(((n - first) as u32).to_le_bytes());
        let end = (n * SECTOR).min(image.len());
        out.extend(&image[first * SECTOR..end]);
        out.resize(out.len() + (n * SECTOR - end), 0);
    }
    out
}

/// The image again; an error for a damaged file (runs past the end, out of order).
pub fn expand(sparse: &[u8]) -> Result<Vec<u8>, String> {
    if sparse.len() < 16 || &sparse[..8] != MAGIC {
        return Err("not a sparse image".into());
    }
    let size = u64::from_le_bytes(sparse[8..16].try_into().unwrap_or_default());
    if size > 1 << 32 {
        return Err("sparse image too large".into());
    }
    let mut image = vec![0u8; size as usize];
    let (mut at, mut next) = (16, 0u64);
    while at < sparse.len() {
        let head = sparse.get(at..at + 12).ok_or("truncated run")?;
        let first = u64::from_le_bytes(head[..8].try_into().unwrap_or_default());
        let count = u64::from(u32::from_le_bytes(head[8..].try_into().unwrap_or_default()));
        let bytes = (count as usize) * SECTOR;
        let data = sparse.get(at + 12..at + 12 + bytes).ok_or("truncated run")?;
        let start = first.checked_mul(SECTOR as u64).ok_or("bad run")? as usize;
        if first < next || start >= image.len() {
            return Err("runs out of order or past the end".into());
        }
        let end = (start + bytes).min(image.len());
        image[start..end].copy_from_slice(&data[..end - start]);
        next = first + count;
        at += 12 + bytes;
    }
    Ok(image)
}
