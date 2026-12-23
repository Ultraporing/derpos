//! The ext4 journal: a write error in the middle of a checkpoint (QEMU's blkdebug) leaves what a crash after the
//! commit leaves, and the next read-write mount replays it.

use super::*;
use crate::disk::mkdisk::{LINUX_START, SECTOR};

const DISK: &str = "ext4j.img";

/// (the superblock says "needs recovery", start of the log in the journal superblock) as they are on the disk.
fn journal_state(path: &Path) -> Option<(bool, u32)> {
    let image = fs::read(path).ok()?;
    let part = LINUX_START * SECTOR;
    let flags = *image.get(part + 1024 + 0x60)?;
    // the journal mkext4 makes is the only block in the partition that starts like a journal superblock
    let head = image[part..].chunks_exact(4096).find(|b| b[..8] == [0xC0, 0x3B, 0x39, 0x98, 0, 0, 0, 4])?;
    Some((flags & 4 != 0, u32::from_be_bytes(head[0x1C..0x20].try_into().ok()?)))
}

pub fn g_ext4_journal(r: &mut R) {
    let disk = r.new_disk(DISK);
    r.tool_ok("mkext4", &[s_(&disk), "--journal".into()]);
    // block 1 of the volume (the group descriptors) is written by the checkpoint only
    let broken = format!(
        "driver=blkdebug,node-name=jd,image.driver=file,image.filename={DISK},inject-error.0.event=none,inject-error.0.iotype=write,\
         inject-error.0.errno=5,inject-error.0.sector={}",
        LINUX_START + 8
    );
    let o = r.boot(
        sv!["-blockdev", broken, "-device", "ide-hd,drive=jd,bus=ide.1"],
        steps!["mount d0p2 -w", "mkdir made", "write after.txt x"],
    );
    r.check(
        "ext4 journal: a failed checkpoint stops further writes",
        o[0].contains("(ext4) read-write") && o[2].contains("mount again to replay the journal"),
    );
    let dirty = journal_state(&disk);
    refusals(r, &disk);
    let o = r.boot(
        r.attach("ahci", &base(&disk)),
        steps![
            "mount d0p2",
            "mount d0p2 -w",
            "ls",
            "write made/new.txt after the replay",
            "mount d0p2",
            "cat made/new.txt"
        ],
    );
    r.check(
        "ext4 journal: a volume that needs recovery is not mounted read-only",
        dirty.is_some_and(|(recover, start)| recover && start != 0) && o[0].contains("needs recovery"),
    );
    r.check(
        "ext4 journal: mounting read-write replays the journal",
        o[1].contains("ext4: journal replayed") && o[1].contains("(ext4) read-write") && o[2].contains("made"),
    );
    r.check(
        "ext4 journal: writes after the replay work and leave the journal empty",
        o[5].contains("after the replay") && journal_state(&disk) == Some((false, 0)),
    );
}

/// Offset of the journal superblock in the image.
fn journal_at(image: &[u8]) -> usize {
    let part = LINUX_START * SECTOR;
    let found = image[part..].chunks_exact(4096).position(|b| b[..8] == [0xC0, 0x3B, 0x39, 0x98, 0, 0, 0, 4]);
    part + 4096 * found.unwrap_or_else(|| fatal("no journal in the ext4 image"))
}

/// A copy of the dirty volume, changed by `change`.
fn tampered(r: &R, disk: &Path, name: &str, change: impl FnOnce(&mut Vec<u8>)) -> PathBuf {
    let mut image = fs::read(disk).unwrap_or_else(|e| fatal(&format!("{}: {e}", disk.display())));
    change(&mut image);
    let path = r.work.join(name);
    fs::write(&path, image).unwrap_or_else(|e| fatal(&format!("{}: {e}", path.display())));
    path
}

/// A disk with one swap partition that holds a hibernation image.
fn hibernated_swap(r: &R) -> PathBuf {
    let (start, sectors) = (2048u32, 2048u32);
    let mut image = vec![0u8; (start + sectors) as usize * SECTOR];
    image[446 + 4] = 0x82;
    image[446 + 8..446 + 12].copy_from_slice(&start.to_le_bytes());
    image[446 + 12..446 + 16].copy_from_slice(&sectors.to_le_bytes());
    image[510..512].copy_from_slice(&[0x55, 0xAA]);
    image[start as usize * SECTOR + 4086..][..9].copy_from_slice(b"S1SUSPEND");
    let path = r.work.join("swap.img");
    fs::write(&path, image).unwrap_or_else(|e| fatal(&format!("{}: {e}", path.display())));
    path
}

/// What must not be replayed: a wrong superblock checksum, a journal over itself, a revoke list that names blocks
/// past the volume, a hibernated Linux, and the mount at the start.
fn refusals(r: &mut R, disk: &Path) {
    let part = LINUX_START * SECTOR;
    let checksum = tampered(r, disk, "ext4sum.img", |i| i[part + 1024 + 0x65] |= 4);
    // inode 8 (inode table in block 4): two extents over the same blocks
    let overlap = tampered(r, disk, "ext4run.img", |i| {
        let map = part + 4 * 4096 + 7 * 256 + 0x28;
        let first: [u8; 12] = i[map + 12..map + 24].try_into().unwrap();
        i[map + 2] = 2;
        i[map + 12 + 4..map + 12 + 6].copy_from_slice(&512u16.to_le_bytes());
        let mut second = first;
        second[0..4].copy_from_slice(&512u32.to_le_bytes());
        second[4..6].copy_from_slice(&512u16.to_le_bytes());
        i[map + 24..map + 36].copy_from_slice(&second);
    });
    let revoke = tampered(r, disk, "ext4rev.img", |i| {
        let journal = journal_at(i);
        let word = |i: &[u8], at: usize| u32::from_be_bytes(i[at..at + 4].try_into().unwrap());
        let (sequence, start) = (word(i, journal + 0x18), word(i, journal + 0x1C));
        let block = &mut i[journal + start as usize * 4096..][..4096];
        block.fill(0);
        for (at, value) in [(0, 0xC03B_3998), (4, 5), (8, sequence), (12, 24), (16, u32::MAX), (20, u32::MAX)] {
            block[at..at + 4].copy_from_slice(&u32::to_be_bytes(value));
        }
    });
    let images = [&checksum, &overlap, &revoke];
    let mut disks = Vec::new();
    for (port, image) in images.iter().enumerate() {
        disks.extend(r.ide_n(&base(image), &format!("t{port}"), port + 1, false));
    }
    let o = r.boot(disks, steps!["mount d0p2 -w", "mount d1p2 -w", "mount d2p2 -w"]);
    let untouched = |p: &Path| journal_state(p).is_some_and(|(recover, start)| recover && start != 0);
    r.check(
        "ext4 journal: a wrong superblock checksum stops the replay",
        o[0].contains("superblock checksum") && untouched(&checksum),
    );
    r.check(
        "ext4 journal: overlapping journal runs are refused",
        o[1].contains("damaged ext4 journal") && untouched(&overlap),
    );
    r.check(
        "ext4 journal: a revoked block past the volume is refused",
        o[2].contains("damaged ext4 journal") && untouched(&revoke),
    );

    let asleep = tampered(r, disk, "ext4hib.img", |_| {});
    let mut disks = r.ide_n(&base(&asleep), "h0", 1, false);
    disks.extend(r.ide_n(&base(&hibernated_swap(r)), "h1", 2, false));
    let o = r.boot(disks, steps!["mount d0p2 -w"]);
    r.check(
        "ext4 journal: nothing is replayed while a Linux is hibernated",
        o[0].contains("hibernated") && untouched(&asleep),
    );

    let start = tampered(r, disk, "ext4boot.img", |_| {});
    r.boot_stick("autoj.img", "[Storage]\\nMount = d1p2 -w\\n");
    let mut disks = r.ide_n("autoj.img", "b0", 1, false);
    if let Some(device) = disks.last_mut() {
        *device += ",bootindex=0";
    }
    disks.extend(r.ide_n(&base(&start), "b1", 2, false));
    let o = r.boot(disks, steps!["mount", "ls"]);
    r.check(
        "ext4 journal: the mount at the start does not replay",
        !o[0].contains("ext4") && !o[0].is_empty() && untouched(&start),
    );
}
