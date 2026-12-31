//! apfs: volumes made by `mkapfs` (apfsprogs) and filled through the Linux driver linux-apfs-rw, then damaged and
//! hostile copies of them.
//!
//! tools/fixtures/apfs/*.sparse are 16 MiB containers (`derptool sparse`), `case-sensitive` made with `mkapfs -s`.
//! Both were checked with `apfsck -cuw` after filling. Made once in the Alpine VM with both tools built there:
//!
//!     mkapfs -L DerpApfs [-s] /dev/sda && mount -t apfs -o readwrite /dev/sda /mnt && cd /mnt
//!     echo 'Hello from APFS' > hello.txt; echo 'a long name' > 'A long name with spaces.txt'
//!     echo 'umlauts' > 'Grüße.txt'; mkdir -p dir/sub; echo 'deep down' > dir/sub/deep.txt
//!     mkdir many; 300 empty files many/f0.txt .. f299.txt; echo 'file 299' > many/f299.txt
//!     for i in 1..10: seq $i 700 | head -c 6000 >> frag.bin; sync; seq $i 700 | head -c 5000 >> other.bin; sync
//!     printf BEGIN > sparse.bin; printf END | dd of=sparse.bin bs=1 seek=1048576 conv=notrunc
//!     ln -s dir/sub/deep.txt link; ln hello.txt hard.txt; echo zipped > compressed.txt

use super::luks2::{disk, fixture};
use super::*;

const BLOCK: usize = 4096;
/// The superblock of the only volume: its checksum is redone after every change.
const VOLUME_MAGIC: &[u8] = b"APSB";
const CONTAINER_MAGIC: &[u8] = b"NXSB";

fn image(name: &str) -> Vec<u8> {
    let packed = fixture(&format!("apfs/{name}.sparse"));
    crate::sparse::expand(&packed).unwrap_or_else(|e| fatal(&format!("apfs fixture {name}: {e}")))
}

fn reseal(block: &mut [u8]) {
    const MOD: u64 = 0xFFFF_FFFF;
    let (mut low, mut high) = (0u64, 0u64);
    for word in block[8..].chunks_exact(4) {
        low = (low + u64::from(u32::from_le_bytes(word.try_into().unwrap()))) % MOD;
        high = (high + low) % MOD;
    }
    let first = MOD - (low + high) % MOD;
    let second = MOD - (low + first) % MOD;
    block[..8].copy_from_slice(&(first | second << 32).to_le_bytes());
}

/// Changes every block that `change` says it changed, with its checksum redone.
fn patch(mut image: Vec<u8>, change: impl Fn(&mut [u8]) -> bool) -> Vec<u8> {
    let mut changed = 0;
    for block in image.chunks_exact_mut(BLOCK) {
        if change(block) {
            reseal(block);
            changed += 1;
        }
    }
    if changed == 0 {
        fatal("apfs: nothing to patch in the fixture");
    }
    image
}

fn le16(block: &[u8], at: usize) -> usize {
    usize::from(u16::from_le_bytes([block[at], block[at + 1]]))
}

fn encrypted(image: Vec<u8>) -> Vec<u8> {
    patch(image, |b| {
        let found = &b[32..36] == VOLUME_MAGIC;
        if found {
            b[264] &= !1; // APFS_FS_UNENCRYPTED
        }
        found
    })
}

/// The same volume twice in the container, and one that is not there.
fn two_volumes(image: Vec<u8>) -> Vec<u8> {
    patch(image, |b| {
        let found = &b[32..36] == CONTAINER_MAGIC;
        if found {
            b[180..184].copy_from_slice(&100u32.to_le_bytes());
            let first: [u8; 8] = b[184..192].try_into().unwrap();
            b[192..200].copy_from_slice(&first);
            b[200..208].copy_from_slice(&0xDEADu64.to_le_bytes());
        }
        found
    })
}

/// Sets the "compressed" flag of the inode named compressed.txt, found through the table of its leaf.
fn compressed(image: Vec<u8>) -> Vec<u8> {
    patch(image, |b| {
        // a leaf of the file system tree with variable records
        if b[24] != 2 && b[24] != 3 || b[28] != 0x0E || le16(b, 34) != 0 || le16(b, 32) & 4 != 0 {
            return false;
        }
        let toc = 56 + le16(b, 40);
        let keys = toc + le16(b, 42);
        let end = BLOCK - if le16(b, 32) & 1 != 0 { 40 } else { 0 };
        let mut found = false;
        for i in 0..le16(b, 36) {
            let at = toc + 8 * i;
            let key = keys + le16(b, at);
            let (value, length) = (end - le16(b, at + 4), le16(b, at + 6));
            let inode = b[key + 7] >> 4 == 3;
            if inode && b[value..value + length].windows(15).any(|w| w == b"compressed.txt\0") {
                b[value + 68] |= 0x20; // UF_COMPRESSED
                found = true;
            }
        }
        found
    })
}

/// Every index node of the file system tree points back to the tree's root (object id 0x404 in these images).
fn looping(image: Vec<u8>) -> Vec<u8> {
    patch(image, |b| {
        if b[24] != 2 || b[28] != 0x0E || le16(b, 34) == 0 {
            return false;
        }
        let toc = 56 + le16(b, 40);
        let root: [u8; 8] = b[8..16].try_into().unwrap();
        for i in 0..le16(b, 36) {
            let value = BLOCK - 40 - le16(b, toc + 8 * i + 4);
            b[value..value + 8].copy_from_slice(&root);
        }
        true
    })
}

/// One byte of each volume superblock is flipped, the checksum left as it was.
fn corrupted(mut image: Vec<u8>) -> Vec<u8> {
    for block in image.chunks_exact_mut(BLOCK) {
        if &block[32..36] == VOLUME_MAGIC {
            block[1000] ^= 0xFF;
        }
    }
    image
}

fn disks(r: &R, list: &[(&str, Vec<u8>)]) -> Vec<String> {
    let mut extra = Vec::new();
    for (n, (name, data)) in list.iter().enumerate() {
        let d = disk(r, &format!("apfs-{name}"), data);
        extra.extend(sv!["-drive", format!("format=raw,file={},if=none,id=a{n}", base(&d)), "-device"]);
        extra.push(format!("ide-hd,drive=a{n},bus=ide.{n}"));
    }
    extra
}

/// frag.bin as the fill script wrote it.
fn frag() -> Vec<u8> {
    let mut out = Vec::new();
    for i in 1..=10 {
        let chunk: String = (i..=700).map(|n| format!("{n}\n")).collect();
        out.extend_from_slice(&chunk.as_bytes()[..chunk.len().min(6000)]);
    }
    out
}

fn read_steps(part: &str) -> Vec<Step> {
    steps![
        format!("mount {part}"),
        "ls",
        "sum hello.txt",
        "sum \"A long name with spaces.txt\"",
        "sum Grüße.txt",
        "sum dir/sub/deep.txt",
        "sum many/f299.txt",
        "ls many",
        "sum frag.bin",
        "peek frag.bin 4094 6",
        "sum sparse.bin",
        "peek sparse.bin 1048574 5",
        "cat link",
        "sum hard.txt",
        "cat HELLO.TXT",
        "write new.txt x",
        format!("mount {part} -w"),
        // the link's target, not the link: 10 bytes, not the 16 of its text
        format!("mount {part}"),
        "stat link"
    ]
}

fn read_checks(r: &mut R, label: &str, o: &Outs, folds: bool) {
    r.check(&format!("apfs {label}: mounted read-only"), o[0].contains("(APFS) read-only"));
    r.check(
        &format!("apfs {label}: names listed"),
        ["Grüße.txt", "A long name with spaces.txt", "dir", "many", "link", "hard.txt"]
            .iter()
            .all(|name| o[1].contains(name)),
    );
    r.check(
        &format!("apfs {label}: file contents"),
        o[2].contains("16 bytes, sum 1308")
            && o[3].contains("12 bytes, sum 1020")
            && o[4].contains("8 bytes, sum 789")
            && o[5].contains("10 bytes, sum 896")
            && o[6].contains("9 bytes, sum 622"),
    );
    r.check(&format!("apfs {label}: a folder of 300 files"), o[7].matches(".txt").count() == 300);
    let part: String = frag()[4094..4100].iter().map(|b| format!("{b:02x} ")).collect();
    r.check(
        &format!("apfs {label}: a file in many extents, whole and from the middle"),
        o[8].contains("26830 bytes, sum 1107455") && o[9].contains(part.trim_end()),
    );
    r.check(
        &format!("apfs {label}: a sparse file"),
        o[10].contains("1048579 bytes, sum 572") && o[11].contains("00 00 45 4e 44"),
    );
    r.check(
        &format!("apfs {label}: symbolic and hard link"),
        o[12].contains("deep down") && o[13].contains("16 bytes, sum 1308"),
    );
    r.check(&format!("apfs {label}: case of names as on the volume"), o[14].contains("Hello from APFS") == folds);
    r.check(&format!("apfs {label}: stat follows a link at the end of a path"), o[18].contains("file, 10 bytes"));
    r.check(
        &format!("apfs {label}: nothing is written"),
        o[15].contains("read-only") && o[16].contains("only be read"),
    );
}

pub fn g_apfs(r: &mut R) {
    let folding = image("case-insensitive");
    let exact = image("case-sensitive");
    let list = [
        ("folding", folding.clone()),
        ("exact", compressed(exact.clone())),
        ("encrypted", encrypted(folding.clone())),
        ("two", two_volumes(folding.clone())),
        ("corrupted", corrupted(folding.clone())),
        ("looping", looping(exact)),
    ];
    let mut p = Plan::default();
    let first = p.add(read_steps("d0p1"));
    let second = p.add(read_steps("d1p1"));
    let zipped = p.add(steps!["mount d1p1", "cat compressed.txt"]);
    let refused = p.add(steps!["mount d2p1"]);
    let two = p.add(steps!["mount d3p1", "ls", "cat \"DerpApfs (2)/dir/sub/deep.txt\"", "sum DerpApfs/frag.bin"]);
    let damaged = p.add(steps!["mount d4p1", "mount d5p1", "lsblk", "echo alive"]);
    let extra = disks(r, &list);
    let all = r.boot(extra, p.steps);
    read_checks(r, "ignoring case", &all.seg(first), true);
    read_checks(r, "case-sensitive", &all.seg(second), false);
    r.check("apfs: a compressed file is refused", all.seg(zipped)[1].contains("compressed (decmpfs) file"));
    r.check("apfs: an encrypted volume is refused", all.seg(refused)[0].contains("encrypted APFS volume"));
    let two = all.seg(two);
    r.check(
        "apfs: a container with two volumes lists them as folders",
        two[1].contains("DerpApfs (2)")
            && two[1].contains("volume 3")
            && two[2].contains("deep down")
            && two[3].contains("26830 bytes"),
    );
    let damaged = all.seg(damaged);
    r.check("apfs: a wrong checksum is refused", damaged[0].contains("bad checksum"));
    r.check(
        "apfs: a tree that points back to itself ends in an error",
        damaged[1].contains("damaged APFS") && damaged[3].contains("alive"),
    );
}
