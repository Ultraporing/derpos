//! `fshost suite`: the bounded run of the regress group and of CI, on the volumes of tools/fixtures. The same seed
//! gives the same damage. One PASS or FAIL line per check, details below a failure.

use crate::{checks, crafted, hostile, ops, pieces, powercut, sparse, walk};
use std::path::Path;

/// (name of the check, driver, fixture); `xfs-1k` and `xfs-2k` have directory blocks of several filesystem blocks,
/// `xfs-parent` is as `mkfs.xfs` 7 makes it (parent pointers, metadata directory), `hfsplus-journal` as
/// `mkfs.hfsplus -J 512k` does.
const POWER_CUT: [(&str, &str, &str); 8] = [
    ("btrfs", "btrfs", "fshost/btrfs"),
    ("xfs", "xfs", "fshost/xfs"),
    ("xfs-1k", "xfs", "fshost/xfs-1k"),
    ("xfs-2k", "xfs", "fshost/xfs-2k"),
    ("xfs-split", "xfs", "fshost/xfs-split"),
    ("hfsplus", "hfsplus", "fshost/hfsplus"),
    ("hfsplus-journal", "hfsplus", "fshost/hfsplus-journal"),
    ("xfs-parent", "xfs", "fshost/xfs-parent"),
];
const HOSTILE: [(&str, &str, &str); 6] = [
    ("btrfs", "btrfs", "fshost/btrfs"),
    ("xfs", "xfs", "fshost/xfs"),
    ("xfs-1k", "xfs", "fshost/xfs-1k"),
    ("hfsplus", "hfsplus", "fshost/hfsplus"),
    ("apfs", "apfs", "apfs/case-insensitive"),
    ("xfs-parent", "xfs", "fshost/xfs-parent"),
];
const ROUNDS: u64 = 600;

fn fixture(name: &str) -> Result<Vec<u8>, String> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures").join(format!("{name}.sparse"));
    std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display())).and_then(sparse::open)
}

fn report(name: String, failures: &[String]) -> bool {
    println!("{} {name}", if failures.is_empty() { "PASS" } else { "FAIL" });
    failures.iter().take(6).for_each(|f| println!("  {f}"));
    failures.is_empty()
}

/// `true` if every check passed.
pub fn run() -> Result<bool, String> {
    let mut ok = true;
    for (name, fs, image) in POWER_CUT {
        let changes = match name {
            "xfs-split" => ops::split_folder(),
            "xfs-parent" => ops::parents(),
            _ => ops::script(24),
        };
        let settings = powercut::Settings { ops: changes, per_change: 24, keep: None };
        let found = powercut::run(fs, walk::driver(fs), &fixture(image)?, &settings)?;
        ok &= report(format!("fs robustness: {name} survives power cuts"), &found.failures);
    }
    let failures = pieces::run(walk::driver("btrfs"), &fixture("fshost/btrfs")?);
    ok &= report("fs robustness: btrfs reads a long file in pieces".into(), &failures);
    let failures = checks::btrfs_cut(walk::driver("btrfs"), &fixture("fshost/btrfs")?);
    ok &= report("fs robustness: btrfs cuts a file of many extents".into(), &failures);
    let failures = checks::btrfs_cut_refusals(walk::driver("btrfs"), &fixture("fshost/btrfs-cut")?);
    ok &= report("fs robustness: btrfs refuses before it cuts".into(), &failures);
    let failures = checks::btrfs_damaged(walk::driver("btrfs"), &fixture("fshost/btrfs")?);
    ok &= report("fs robustness: btrfs removes files despite damage".into(), &failures);
    for name in ["xfs", "xfs-1k"] {
        let failures = checks::xfs_folder_limit(walk::driver("xfs"), &fixture(&format!("fshost/{name}"))?);
        ok &= report(format!("fs robustness: {name} keeps folders within its limit"), &failures);
    }
    let failures = checks::journal_elsewhere(walk::driver("hfsplus"), &fixture("fshost/hfsplus-journal")?);
    ok &= report("fs robustness: hfsplus refuses a misplaced journal".into(), &failures);
    let failures = checks::journal_names(walk::driver("hfsplus"), &fixture("fshost/hfsplus-journal")?);
    ok &= report("fs robustness: hfsplus keeps its journal".into(), &failures);
    for fs in ["xfs", "hfsplus"] {
        let failures = crafted::run(fs, walk::driver(fs), &fixture(&format!("fshost/{fs}"))?, None);
        ok &= report(format!("fs robustness: {fs} refuses crafted volumes"), &failures);
    }
    for (name, fs, image) in HOSTILE {
        let (found, reached) = hostile::run(fs, walk::driver(fs), &fixture(image)?, 1, ROUNDS, None);
        // a run that only meets refused mounts would test nothing
        let mut failures = found;
        // APFS is only read; the others must get as far as writing, and change things there
        let (written, changes) = if fs == "apfs" { (0, 0) } else { (ROUNDS / 2, ROUNDS * 10) };
        for (what, got, least) in [
            ("damaged volumes read", reached.read, ROUNDS / 2),
            ("damaged volumes written to", reached.written, written),
            ("changes made to them", reached.changes, changes),
        ] {
            if got < least {
                failures.push(format!("only {got} {what}, at least {least} expected"));
            }
        }
        ok &= report(format!("fs robustness: {name} takes damaged volumes"), &failures);
    }
    Ok(ok)
}
