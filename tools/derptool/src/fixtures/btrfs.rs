//! btrfs fixtures, including the word texts for zstd and LZO.

use super::mt::Mt;
use super::*;

pub fn btrfs_plain(dir: &Path) -> R<()> {
    put(dir, "small.txt", b"tiny btrfs file")?;
    put(dir, "medium.bin", &range256(300))?;
    put(dir, "text.txt", &b"compressible line of text ".repeat(40000))?;
    put(dir, "sub/inside.txt", b"inside the subvolume")?;
    // incompressible data, any bytes will do (the checks use hashes read back from the mounted volume)
    let mut x: u64 = 0x9e37_79b9_7f4a_7c15;
    interleaved(dir, 200, &mut |_, _| {
        (0..4096)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                (x >> 24) as u8
            })
            .collect()
    })?;
    mkdir(dir, "many")?;
    fill_dir(dir, "many", 2000, b"y")?;
    symlink("small.txt", &dir.join("link"))
}

pub const ZSTD_WORDS: [&str; 10] = [
    "derp", "kernel", "block", "extent", "zstd", "btrfs", "file", "tree", "node", "leaf",
];
pub const LZO_WORDS: [&str; 10] = [
    "lzo", "derp", "sector", "page", "extent", "tree", "inode", "leaf", "name", "key",
];

/// " ".join(random.choice(words) + str(random.randrange(30)) for _ in range(count)) after random.seed(seed)
fn words(dir: &Path, name: &str, seed: u32, list: &[&str; 10], count: usize) -> R<()> {
    let mut mt = Mt::seeded(seed);
    let mut text = String::new();
    for i in 0..count {
        if i > 0 {
            text.push(' ');
        }
        let w = mt.below(10) as usize;
        let n = mt.below(30);
        text.push_str(list[w]);
        text.push_str(&n.to_string());
    }
    put(dir, name, text.as_bytes())
}

/// btrfs-zstd
pub fn zstd(dir: &Path) -> R<()> {
    words(dir, "zstd_text.txt", 3, &ZSTD_WORDS, 150000)?;
    put(dir, "zstd_small.txt", &b"a small file ".repeat(20))
}

/// btrfs-lzo
pub fn lzo(dir: &Path) -> R<()> {
    words(dir, "lzo_text.txt", 5, &LZO_WORDS, 120000)?;
    put(dir, "lzo_small.txt", &b"a small lzo file ".repeat(20))
}
