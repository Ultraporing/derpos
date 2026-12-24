//! Deleting and renaming in a large NTFS directory, emptying a grown folder and growing the MFT; the indexes are
//! walked from outside, also after every single write of a run of deletes.

use super::*;
use std::collections::BTreeSet;
use std::io::{Seek, SeekFrom, Write};

fn long(i: usize) -> String {
    format!("renamed-{i:03}-{}.txt", "to-a-much-longer-name-".repeat(4))
}

fn index_ok(disk: &Path, start: u64, folder: &str, expected: &[String]) -> bool {
    let mut args = vec![s_(disk), start.to_string(), folder.to_string()];
    args.extend_from_slice(expected);
    crate::check::run("ntfs-check", &args) == 0
}

pub fn ntfs_grown_checks(r: &mut R, image: &Path, start: u64) {
    let disk = r.work.join("ntfsgrow.img");
    let _ = fs::copy(image, &disk);
    let mut steps = vec![Step::C("mount d0p1 -w".into())];
    // 250 of the 300 entries of a folder, in an order that hits inner nodes and empties leaves
    steps.extend((0..250).map(|i| Step::C(format!("rm many/f{:03}.txt", i * 7 % 300))));
    let kept: Vec<usize> = (250..300).map(|i| i * 7 % 300).collect();
    steps.extend(kept[..20].iter().map(|&i| Step::C(format!("mv many/f{i:03}.txt many/{}", long(i)))));
    steps.push(Step::C("mkdir grown".into()));
    steps.extend((0..200).map(|i| Step::C(format!("write grown/file-with-a-long-name-{:03}.txt x", i * 13 % 200))));
    steps.extend((0..200).map(|i| Step::C(format!("rm grown/file-with-a-long-name-{:03}.txt", i * 11 % 200))));
    steps.push(Step::C("rm grown".into()));
    steps.extend((0..100).map(|i| Step::C(format!("write new-{i:03}.txt x"))));
    steps.extend(steps!["ls", "ls many"]);
    let count = steps.len();
    let o = r.boot(r.ide_n(&base(&disk), "g0", 1, false), steps);
    let (root, many) = (&o[count - 2], &o[count - 1]);
    let mut names: Vec<String> = kept[..20].iter().map(|&i| long(i)).collect();
    names.extend(kept[20..].iter().map(|i| format!("f{i:03}.txt")));
    r.check(
        "NTFS: delete and rename in a large folder, a grown folder emptied and removed",
        names.iter().all(|n| many.contains(n.as_str()))
            && many.matches(".txt").count() == 50
            && !root.contains("grown"),
    );
    r.check("NTFS: the MFT grows for new files", (0..100).all(|i| root.contains(&format!("new-{i:03}.txt"))));
    r.check(
        "NTFS: the changed indexes are sound, checked from outside",
        index_ok(&disk, start, "many", &names) && index_ok(&disk, start, "", &[]),
    );
    torn_writes(r, image, start);
}

/// Deletes in a folder with a large index, with every write logged (QEMU's blklogwrites). Each prefix of the log is a
/// disk after a power cut: a name may be missing from the index only from its own delete on.
fn torn_writes(r: &mut R, image: &Path, start: u64) {
    let (disk, log) = (r.work.join("torn-ntfs.img"), r.work.join("torn-ntfs.log"));
    let _ = fs::copy(image, &disk);
    let _ = fs::write(&log, []);
    // neighbours one after the other, so that whole leaves empty and are merged
    let order: Vec<String> = (0..250).map(|i| format!("f{i:03}.txt")).collect();
    let mut steps = vec![Step::C("mount d0p1 -w".into())];
    steps.extend(order.iter().map(|n| Step::C(format!("rm many/{n}"))));
    let drive = format!(
        "driver=blklogwrites,node-name=t0,file.driver=file,file.filename={},log.driver=file,log.filename={}",
        base(&disk),
        base(&log)
    );
    r.boot(sv!["-blockdev", drive, "-device", "ide-hd,drive=t0,bus=ide.0"], steps);
    let good = replay(image, &r.work.join("torn-replay.img"), &log, start, &order);
    if let Err(why) = &good {
        eprintln!("torn writes: {why}");
    }
    r.check("NTFS: after every write of 250 deletes all other names are still in the index", good.is_ok());
    for name in ["torn-ntfs.img", "torn-ntfs.log", "torn-replay.img"] {
        let _ = fs::remove_file(r.work.join(name));
    }
}

fn replay(image: &Path, work: &Path, log: &Path, start: u64, order: &[String]) -> Result<(), String> {
    fs::copy(image, work).map_err(|e| e.to_string())?;
    let log = fs::read(log).map_err(|e| e.to_string())?;
    let mut disk = fs::OpenOptions::new().write(true).open(work).map_err(|e| e.to_string())?;
    let mut ntfs = Ntfs::open(work, start).ok_or("no NTFS")?;
    let (number, _) = ntfs.root_record("many").ok_or("no folder many")?;
    let all = names(&mut ntfs, number).ok_or("the folder cannot be walked")?;
    let (mut deleted, mut writes, mut at) = (0, 0, 512);
    // a superblock sector, then per request a header sector (sector, count, flags) and the data
    while at + 512 <= log.len() {
        let (sector, count, flags) = (u64_at(&log, at), u64_at(&log, at + 8), u64_at(&log, at + 16));
        at += 512;
        if flags & 4 != 0 || count == 0 {
            if (sector, count, flags) == (0, 0, 0) {
                break;
            }
            continue;
        }
        let data = log.get(at..at + count as usize * 512).ok_or("the log is cut off")?;
        at += data.len();
        writes += 1;
        disk.seek(SeekFrom::Start(sector * 512)).map_err(|e| e.to_string())?;
        disk.write_all(data).map_err(|e| e.to_string())?;
        let now = names(&mut ntfs, number).ok_or(format!("write {writes}: the index is broken"))?;
        let gone: BTreeSet<String> = all.difference(&now).cloned().collect();
        // the deletes run one after the other, so what is missing is always the first of them
        if gone.len() > order.len() || !order[..gone.len()].iter().all(|n| gone.contains(n)) || gone.len() < deleted {
            let early: Vec<&String> = gone.iter().filter(|n| !order[..deleted].contains(n)).take(5).collect();
            return Err(format!("write {writes}: missing before their delete (or back again): {early:?}"));
        }
        deleted = gone.len();
    }
    if deleted != order.len() {
        return Err(format!("{writes} writes, {deleted} names missing at the end"));
    }
    Ok(())
}

/// The names reachable through the $I30 tree of the folder in MFT record `number`.
fn names(v: &mut Ntfs, number: u64) -> Option<BTreeSet<String>> {
    let (size, mut at) = (v.record, number * v.record);
    let mut lcn = None;
    for &(count, run) in &v.mft {
        if at < count * v.cluster {
            lcn = run;
            break;
        }
        at -= count * v.cluster;
    }
    let offset = lcn? * v.cluster + at;
    let record = Ntfs::fix(&v.read(offset, size as usize)?)?;
    let attrs = Ntfs::attrs(&record);
    let root = &attrs.iter().find(|a| a.kind == 0x90)?.data;
    let value = root.get(u16_at(root, 0x14) as usize..)?;
    let block = u32_at(value, 8) as usize;
    let unit = if block as u64 >= v.cluster { v.cluster } else { 512 };
    let runs = match attrs.iter().find(|a| a.kind == 0xA0) {
        Some(a) => Ntfs::decode_runs(&a.data)?,
        None => Vec::new(),
    };
    let mut out = BTreeSet::new();
    let mut nodes = vec![value.get(16..)?.to_vec()];
    let mut seen = 0;
    while let Some(node) = nodes.pop() {
        let mut at = u32_at(&node, 0) as usize;
        loop {
            let e = node.get(at..)?;
            let (length, flags) = (u16_at(e, 8) as usize, *e.get(12)?);
            if flags & 1 != 0 {
                let child = u64_at(e.get(length.checked_sub(8)?..length)?, 0) * unit;
                nodes.push(index_block(v, &runs, child, block)?);
                seen += 1;
                if seen > 4096 {
                    return None;
                }
            }
            if flags & 2 != 0 {
                break;
            }
            let units: Vec<u16> = (0..*e.get(16 + 0x40)? as usize).map(|i| u16_at(e, 16 + 0x42 + 2 * i)).collect();
            out.insert(String::from_utf16_lossy(&units));
            at += length.max(16);
        }
    }
    Some(out)
}

/// The node of the INDX block `offset` bytes into the allocation, with the update sequence applied.
fn index_block(v: &mut Ntfs, runs: &[(u64, u64, Option<u64>)], offset: u64, size: usize) -> Option<Vec<u8>> {
    let mut b = Vec::new();
    while b.len() < size {
        let at = offset + b.len() as u64;
        let &(vcn, count, lcn) = runs.iter().find(|r| at >= r.0 * v.cluster && at < (r.0 + r.1) * v.cluster)?;
        let n = ((vcn + count) * v.cluster - at).min((size - b.len()) as u64);
        b.extend(v.read(lcn? * v.cluster + at - vcn * v.cluster, n as usize)?);
    }
    let usa = u16_at(&b, 4) as usize;
    for i in 1..u16_at(&b, 6) as usize {
        let end = i * 512 - 2;
        if b.get(..4)? != b"INDX" || b.get(end..end + 2)? != b.get(usa..usa + 2)? {
            return None;
        }
        b.copy_within(usa + 2 * i..usa + 2 * i + 2, end);
    }
    Some(b.get(0x18..)?.to_vec())
}
