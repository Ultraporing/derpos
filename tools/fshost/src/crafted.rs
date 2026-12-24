//! Volumes built to make a driver read without end or take all memory: known cases that random damage does not
//! reach. Each must end in an error (or a short listing) within the read budget.

use crate::disk::Disk;
use crate::part::Volume;
use crate::walk::{self, Mount};
use crate::watch::{Step, Watch};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::atomic::Ordering;

fn get(disk: &mut Disk, at: u64, length: usize) -> Vec<u8> {
    let mut sectors = vec![0; ((at % 512) as usize + length).div_ceil(512) * 512];
    let _ = disk.read(at / 512, &mut sectors);
    sectors[(at % 512) as usize..][..length].to_vec()
}

fn put(disk: &mut Disk, at: u64, data: &[u8]) {
    let skip = (at % 512) as usize;
    let mut sectors = vec![0; (skip + data.len()).div_ceil(512) * 512];
    let _ = disk.read(at / 512, &mut sectors);
    sectors[skip..skip + data.len()].copy_from_slice(data);
    disk.patch(at / 512, &sectors);
}

fn be(disk: &mut Disk, at: u64, width: usize) -> u64 {
    get(disk, at, width).iter().fold(0, |value, &byte| value << 8 | u64::from(byte))
}

/// The root directory becomes an extent tree whose every pointer leads to the same block, down to an empty leaf.
fn xfs_tree_that_fans_out(disk: &mut Disk) {
    let (block, ag_blocks, root) = (be(disk, 4, 4), be(disk, 0x54, 4), be(disk, 0x38, 8));
    let (inode_size, per_block_log) = (be(disk, 0x68, 2), be(disk, 0x7B, 1));
    let inode = (root >> per_block_log) * block + (root & ((1 << per_block_log) - 1)) * inode_size;
    let max = (block as usize - 72) / 16;
    // three blocks at the end of the first group: levels 2, 1 and the leaf
    let at = |i: u64| ag_blocks - 8 + i;
    for (i, level) in [(0, 2u16), (1, 1), (2, 0)] {
        let mut data = vec![0; block as usize];
        data[..4].copy_from_slice(b"BMA3");
        data[4..6].copy_from_slice(&level.to_be_bytes());
        if level > 0 {
            data[6..8].copy_from_slice(&(max as u16).to_be_bytes());
            for p in 0..max {
                data[72 + max * 8 + p * 8..][..8].copy_from_slice(&at(i + 1).to_be_bytes());
            }
        }
        put(disk, at(i) * block, &data);
    }
    let fork_length = match be(disk, inode + 82, 1) {
        0 => inode_size - 176,
        offset => offset * 8,
    };
    let count = (fork_length as usize - 4) / 16;
    let mut fork = vec![0; fork_length as usize];
    fork[..2].copy_from_slice(&3u16.to_be_bytes());
    fork[2..4].copy_from_slice(&(count as u16).to_be_bytes());
    for p in 0..count {
        fork[4 + count * 8 + p * 8..][..8].copy_from_slice(&at(0).to_be_bytes());
    }
    put(disk, inode + 5, &[3]);
    put(disk, inode + 176, &fork);
}

/// The catalog says it is huge and its first leaf follows itself.
fn hfsplus_leaf_that_follows_itself(disk: &mut Disk) {
    let block = be(disk, 1024 + 40, 4);
    let start = be(disk, 1024 + 272 + 16, 4) * block;
    let node_size = be(disk, start + 14 + 18, 2);
    let leaf = be(disk, start + 14 + 10, 4);
    put(disk, start + leaf * node_size, &(leaf as u32).to_be_bytes());
    put(disk, 1024 + 44, &u32::MAX.to_be_bytes());
    put(disk, 1024 + 272, &(1u64 << 42).to_be_bytes());
    put(disk, 1024 + 272 + 12, &(1u32 << 30).to_be_bytes());
    put(disk, 1024 + 272 + 20, &(1u32 << 30).to_be_bytes());
}

/// The cases for one file system, each with its name; the failures. `keep` writes the volumes as image files, to
/// try them in the kernel.
pub fn run(fs: &str, mount: Mount, image: &[u8], keep: Option<&Path>) -> Vec<String> {
    let cases: &[(&str, fn(&mut Disk))] = match fs {
        "xfs" => &[("an extent tree that fans out without end", xfs_tree_that_fans_out)],
        "hfsplus" => &[("a catalog leaf that follows itself", hfsplus_leaf_that_follows_itself)],
        _ => &[],
    };
    let mut failures = Vec::new();
    for (number, &(name, build)) in cases.iter().enumerate() {
        let mut disk = Disk::new(image);
        build(&mut disk);
        if let Some(folder) = keep
            && let Err(e) = std::fs::write(folder.join(format!("crafted-{fs}.img")), disk.image())
        {
            failures.push(format!("{name}: {e}"));
        }
        disk.budget = Some(200_000);
        let watch = Watch::new(Step::Case, number as u64);
        crate::hostile::INSIDE.store(true, Ordering::Relaxed);
        let result = catch_unwind(AssertUnwindSafe(|| match mount(&Volume::new(disk.clone()), false) {
            Ok(Some(mut fs)) => walk::tree(&mut *fs).values().any(|v| v.starts_with("error")),
            _ => true,
        }));
        crate::hostile::INSIDE.store(false, Ordering::Relaxed);
        drop(watch);
        match result {
            Ok(true) => println!("{fs}: {name}: refused"),
            Ok(false) => failures.push(format!("{name}: not noticed")),
            Err(_) => failures.push(format!("{name}: {}", crate::hostile::PANIC.lock().unwrap())),
        }
    }
    failures
}
