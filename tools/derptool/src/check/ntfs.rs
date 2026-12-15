//! NTFS structure checker (port of tools/ntfs_check.py).
//!
//!     derptool ntfs-check <image> <partition start sector> <folder> [expected-name ...] [file:name=size[:sha256] ...]
//!
//! Walks the $I30 index of a folder the way chkdsk does (see the Python original for the list of checks).
//! Exit code 0 only if everything holds. Every problem is reported as `NTFS CHECK FAILED: <message>`.

mod index;
mod volume;

use super::sha256::{hex, sha256};
use std::collections::HashSet;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};

use index::{Name, check_dir, entries_of};
use volume::{Attr, Volume};
pub type R<T> = Result<T, String>;

fn fail<T>(msg: String) -> R<T> {
    Err(msg)
}

fn get<'a>(b: &'a [u8], at: usize, len: usize) -> R<&'a [u8]> {
    match at.checked_add(len) {
        Some(end) if end <= b.len() => Ok(&b[at..end]),
        _ => fail(format!("structure runs out of its block at {at}+{len} of {}", b.len())),
    }
}
fn u16at(b: &[u8], at: usize) -> R<u16> {
    Ok(u16::from_le_bytes(get(b, at, 2)?.try_into().unwrap()))
}
fn u32at(b: &[u8], at: usize) -> R<u32> {
    Ok(u32::from_le_bytes(get(b, at, 4)?.try_into().unwrap()))
}
fn u64at(b: &[u8], at: usize) -> R<u64> {
    Ok(u64::from_le_bytes(get(b, at, 8)?.try_into().unwrap()))
}
fn utf16(b: &[u8]) -> String {
    let units: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    String::from_utf16_lossy(&units)
}
/// Python's repr() of a string, so messages stay the same as the original's.
fn pyrepr(s: &str) -> String {
    let q = if s.contains('\'') && !s.contains('"') { '"' } else { '\'' };
    let mut out = String::from(q);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == q => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 0x20 || c as u32 == 0x7f => out.push_str(&format!("\\x{:02x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push(q);
    out
}
fn pybytes(b: &[u8]) -> String {
    let mut out = String::from("b'");
    for &c in b {
        match c {
            b'\'' => out.push_str("\\'"),
            b'\\' => out.push_str("\\\\"),
            0x20..=0x7e => out.push(c as char),
            _ => out.push_str(&format!("\\x{c:02x}")),
        }
    }
    out.push('\'');
    out
}
fn bit(bits: &[u8], i: u64) -> R<bool> {
    match bits.get((i / 8) as usize) {
        Some(b) => Ok(b >> (i % 8) & 1 != 0),
        None => fail(format!("bit {i} is outside its bitmap")),
    }
}

fn check_file(vol: &mut Volume, names: &[Name], spec: &str) -> R<()> {
    let (name, rest) = spec.split_once('=').unwrap_or((spec, ""));
    let (size, digest) = rest.split_once(':').unwrap_or((rest, ""));
    let size: u64 = size.trim().parse().map_err(|_| format!("{name}: bad size {size:?}"))?;
    let entry = names.iter().find(|n| n.name == name).ok_or(format!("{name}: no entry"))?;
    let (entry_alloc, entry_size) = entry.sizes;
    if entry_size != size {
        return fail(format!("{name}: directory entry says size {entry_size}, expected {size}"));
    }
    let record = vol.mft_record(entry.record)?;
    let attrs: Vec<Attr> = vol.attrs(&record)?.into_iter().filter(|a| a.kind == 0x80 && a.name.is_empty()).collect();
    if attrs.len() != 1 {
        return fail(format!("{name}: {} unnamed $DATA attributes", attrs.len()));
    }
    let a = &attrs[0].data;
    let data;
    if a[8] == 0 {
        let value_len = u32at(a, 0x10)? as u64;
        if value_len != size || entry_alloc != 0 {
            return fail(format!("{name}: resident value of {value_len} bytes, entry allocated {entry_alloc}"));
        }
        data = vol.attr_data(&record, 0x80, "")?.0.unwrap_or_default();
    } else {
        let (alloc, dsize, init) = (u64at(a, 0x28)?, u64at(a, 0x30)?, u64at(a, 0x38)?);
        if dsize != size || init != size || alloc < size || alloc % vol.cluster != 0 || entry_alloc != alloc {
            return fail(format!(
                "{name}: alloc {alloc} size {dsize} init {init} (entry alloc {entry_alloc}), expected size {size}"
            ));
        }
        let runs = vol.decode_runs(a)?;
        let rec6 = vol.mft_record(6)?;
        let bits = vol.attr_data(&rec6, 0x80, "")?.0.ok_or("$Bitmap has no data")?;
        let (mut covered, mut used) = (0u64, HashSet::new());
        for r in &runs {
            if r.vcn != covered {
                return fail(format!("{name}: run list not contiguous"));
            }
            covered += r.count;
            let Some(lcn) = r.lcn else { continue };
            for c in lcn..lcn + r.count {
                if !used.insert(c) {
                    return fail(format!("{name}: cluster {c} used twice"));
                }
                if !bit(&bits, c)? {
                    return fail(format!("{name}: cluster {c} not marked in $Bitmap"));
                }
            }
        }
        if covered as u128 * vol.cluster as u128 != alloc as u128 {
            return fail(format!(
                "{name}: runs cover {} bytes, allocated {alloc}",
                covered as u128 * vol.cluster as u128
            ));
        }
        data = vol.read_runs(&runs, size)?;
    }
    if data.len() as u64 != size {
        return fail(format!("{name}: content has {} bytes, expected {size}", data.len()));
    }
    if !digest.is_empty() && hex(&sha256(&data)) != digest {
        return fail(format!("{name}: content differs"));
    }
    println!("NTFS FILE OK: {name}, {size} bytes");
    Ok(())
}

fn walk_to_folder(vol: &mut Volume, folder: &str) -> R<u64> {
    let mut number = 5u64;
    for part in folder.split('/').filter(|p| !p.is_empty()) {
        let record = vol.mft_record(number)?;
        let mut found = None;
        let root = vol.attr_data(&record, 0x90, "$I30")?.0.ok_or("not a directory")?;
        let data = vol.attr_data(&record, 0xA0, "$I30")?.0;
        let bs = u32at(&root, 8)? as usize;
        if bs == 0 {
            return fail("index block size 0".into());
        }
        let mut nodes = vec![get(&root, 16, root.len().saturating_sub(16))?.to_vec()];
        if let Some(data) = data {
            for off in (0..data.len()).step_by(bs) {
                let blk = &data[off..(off + bs).min(data.len())];
                if blk.starts_with(b"INDX") {
                    nodes.push(Volume::fix(blk, b"INDX")?[0x18..].to_vec());
                }
            }
        }
        for node in nodes {
            // like the original: a broken node is reported and skipped
            match entries_of(&node, "walk") {
                Err(e) => println!("NTFS CHECK FAILED: {e}"),
                Ok((entries, _)) => {
                    for (key, eref, _, _) in entries {
                        if let Some(k) = key {
                            if utf16(&k).to_lowercase() == part.to_lowercase() {
                                found = Some(eref & 0xFFFF_FFFF_FFFF);
                            }
                        }
                    }
                }
            }
        }
        number = found.ok_or(format!("folder {} not found", pyrepr(part)))?;
    }
    Ok(number)
}

pub fn run(args: &[String]) -> i32 {
    if args.len() < 3 {
        eprintln!(
            "usage: derptool ntfs-check <image> <partition start sector> <folder> [expected-name ...] [file:name=size[:sha256] ...]"
        );
        return 2;
    }
    let result = (|| -> R<()> {
        let start: u64 = args[1].parse().map_err(|_| format!("bad start sector {:?}", args[1]))?;
        let mut vol = Volume::open(&args[0], start)?;
        let number = walk_to_folder(&mut vol, &args[2])?;
        check_dir(&mut vol, number, &args[3..])?;
        Ok(())
    })();
    match result {
        Ok(()) => 0,
        Err(e) => {
            println!("NTFS CHECK FAILED: {e}");
            1
        }
    }
}
