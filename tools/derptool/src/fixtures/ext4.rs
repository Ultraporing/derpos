//! ext4 fixtures: `ext4-write` fills a mounted mkfs.ext4 image, DerpOS changes it (CI step "Write to ext4"), and
//! `ext4-verify` checks the result from a read-only mount. All contents are deterministic.

use super::*;

const MIB: usize = 1 << 20;
const HTREE: usize = 600; // entries in one directory: more than a block in 1 KiB and 4 KiB blocks, so it is hashed
const SMALL: usize = 200;
const FRAG_STEPS: usize = 150;
const CUT: usize = 1_000_001;
const POKE_AT: usize = 4 * MIB - 4;

/// Pattern for the big files: not periodic in 256 or in 4096 bytes, so a misplaced block shows.
fn big() -> Vec<u8> {
    (0..9 * MIB).map(|i| (i * 31 + (i >> 8) * 7 + (i >> 16)) as u8).collect()
}

fn long() -> Vec<u8> {
    (0..100_000usize).map(|i| (i % 253) as u8).collect()
}

fn small_body(i: usize) -> Vec<u8> {
    format!("small file {i}\n").repeat(i % 5 + 1).into_bytes()
}

fn htree_name(i: usize) -> String {
    format!("htree/entry_with_a_long_name_for_hashing_{i:04}")
}

fn frag_block(i: usize, a: bool) -> Vec<u8> {
    vec![(i % if a { 251 } else { 241 }) as u8; 4096]
}

fn link_target() -> String {
    format!("{}medium.bin", "./".repeat(35)) // longer than 60 bytes: stored in a block, not in the inode
}

fn target_old() -> Vec<u8> {
    b"old content\n".repeat(3300)
}

fn target_new() -> Vec<u8> {
    b"NEW CONTENT\n".repeat(4334)
}

fn short_new() -> Vec<u8> {
    b"short\n".repeat(800)
}

pub fn ext4_write(dir: &Path) -> R<()> {
    for d in ["small", "htree", "gonedir", "gonedir/sub"] {
        mkdir(dir, d)?;
    }
    put(dir, "small.txt", b"tiny ext4 file\n")?;
    put(dir, "medium.bin", &range256(300))?;
    for i in 0..SMALL {
        put(dir, &format!("small/s{i:03}.txt"), &small_body(i))?;
    }
    for i in 0..HTREE {
        put(dir, &htree_name(i), format!("h{i}").as_bytes())?;
    }
    interleaved(dir, FRAG_STEPS, &mut |i, a| frag_block(i, a))?;
    put(dir, "big.bin", &big())?;
    put(dir, "big_cut.bin", &big())?;
    put(dir, "target.bin", &target_old())?;
    put(dir, "shrink.bin", &target_old())?;
    put(dir, "grow.bin", &vec![b'g'; 5000])?;
    put(dir, "grow2.bin", b"grow2\n")?;
    put(dir, "new.bin", &target_new())?;
    put(dir, "short.bin", &short_new())?;
    put(dir, "long.bin", &long())?;
    put(dir, "gone.txt", b"to be removed")?;
    for i in 0..20 {
        put(dir, &format!("gonedir/g{i}"), &vec![i as u8; 3000 * i])?;
    }
    put(dir, "gonedir/sub/deep.txt", b"deep")?;
    symlink("medium.bin", &dir.join("link"))?;
    symlink(&link_target(), &dir.join("longlink"))
}

fn same(dir: &Path, name: &str, want: &[u8]) -> R<()> {
    let got = io(fs::read(dir.join(name)))?;
    if got.len() != want.len() {
        return Err(format!("{name}: {} bytes, expected {}", got.len(), want.len()));
    }
    match got.iter().zip(want).position(|(a, b)| a != b) {
        Some(at) => Err(format!("{name}: first difference at byte {at}")),
        None => Ok(()),
    }
}

fn absent(dir: &Path, name: &str) -> R<()> {
    match dir.join(name).symlink_metadata() {
        Ok(_) => Err(format!("{name} should be gone")),
        Err(_) => Ok(()),
    }
}

fn count(dir: &Path, sub: &str) -> R<usize> {
    Ok(io(fs::read_dir(dir.join(sub)))?.count())
}

/// What the DerpOS commands of the CI step did to the tree made by `ext4_write`.
pub fn ext4_verify(dir: &Path) -> R<()> {
    same(dir, "target.bin", &target_new())?;
    same(dir, "shrink.bin", &short_new())?;
    same(dir, "grow.bin", &long())?;
    let mut g2 = b"grow2\n".to_vec();
    g2.resize(70_000, 0);
    same(dir, "grow2.bin", &g2)?;
    let mut b = big();
    b[100..106].copy_from_slice(b"ABCDEF");
    b[POKE_AT..POKE_AT + 8].copy_from_slice(b"BOUNDARY");
    same(dir, "big.bin", &b)?;
    same(dir, "big_cut.bin", &big()[..CUT])?;
    same(
        dir,
        "created.txt",
        b"hello-ext4
",
    )?; // the shell command write adds a newline
    same(dir, "newdir/copy.txt", b"tiny ext4 file\n")?;
    same(dir, "renamed.txt", b"tiny ext4 file\n")?;
    same(dir, "medium.bin", &range256(300))?;
    same(dir, "new.bin", &target_new())?;
    same(dir, "short.bin", &short_new())?;
    same(dir, "long.bin", &long())?;
    for (a, name) in [(true, "frag_a.bin"), (false, "frag_b.bin")] {
        let want: Vec<u8> = (0..FRAG_STEPS).flat_map(|i| frag_block(i, a)).collect();
        same(dir, name, &want)?;
    }
    // small files: s000 moved to htree, s001 renamed, s199 removed, the rest untouched
    for i in 2..SMALL - 1 {
        same(dir, &format!("small/s{i:03}.txt"), &small_body(i))?;
    }
    same(dir, "htree/moved_in.txt", &small_body(0))?;
    same(dir, "small/s001_renamed.txt", &small_body(1))?;
    for n in ["small.txt", "gone.txt", "gonedir", "small/s000.txt", "small/s001.txt", "small/s199.txt"] {
        absent(dir, n)?;
    }
    absent(dir, &htree_name(300))?;
    for i in (0..HTREE).filter(|&i| i != 300) {
        same(dir, &htree_name(i), format!("h{i}").as_bytes())?;
    }
    same(
        dir,
        "htree/added_entry",
        b"fresh
",
    )?;
    for (n, want) in [("htree", HTREE + 1), ("small", SMALL - 2)] {
        let got = count(dir, n)?;
        if got != want {
            return Err(format!("{n} has {got} entries, expected {want}"));
        }
    }
    #[cfg(unix)]
    for (l, t) in [("link", "medium.bin".to_string()), ("longlink", link_target())] {
        let got = io(fs::read_link(dir.join(l)))?;
        if got.to_string_lossy() != t {
            return Err(format!("{l} points to {}", got.display()));
        }
    }
    println!("ext4 write ok");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn big_pattern_is_not_periodic() {
        let b = big();
        assert_eq!(b.len(), 9 * MIB);
        assert_ne!(b[..4096], b[4096..8192]);
        assert_ne!(b[..256], b[256..512]);
    }

    #[test]
    fn link_target_is_a_slow_symlink() {
        assert!(link_target().len() > 60);
    }
}
