//! `fshost suite`: the bounded run of the regress group and of CI, on the volumes of tools/fixtures. The same seed
//! gives the same damage. One PASS or FAIL line per check, details below a failure.

use crate::{crafted, hostile, powercut, sparse, walk};
use std::path::Path;

const POWER_CUT: [&str; 3] = ["btrfs", "xfs", "hfsplus"];
const HOSTILE: [(&str, &str, u64); 4] = [
    ("btrfs", "fshost/btrfs", 600),
    ("xfs", "fshost/xfs", 600),
    ("hfsplus", "fshost/hfsplus", 600),
    ("apfs", "apfs/case-insensitive", 600),
];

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
    for fs in POWER_CUT {
        let settings = powercut::Settings { many: 24, per_change: 24, keep: None };
        let found = powercut::run(fs, walk::driver(fs), &fixture(&format!("fshost/{fs}"))?, &settings)?;
        ok &= report(format!("fs robustness: {fs} survives power cuts"), &found.failures);
    }
    for fs in ["xfs", "hfsplus"] {
        let failures = crafted::run(fs, walk::driver(fs), &fixture(&format!("fshost/{fs}"))?, None);
        ok &= report(format!("fs robustness: {fs} refuses crafted volumes"), &failures);
    }
    for (fs, image, rounds) in HOSTILE {
        let (found, reached) = hostile::run(fs, walk::driver(fs), &fixture(image)?, 1, rounds, None);
        // a run that only meets refused mounts would test nothing
        let mut failures = found;
        // APFS is only read; the others must get as far as writing, and change things there
        let (written, changes) = if fs == "apfs" { (0, 0) } else { (rounds / 2, rounds * 10) };
        for (what, got, least) in [
            ("damaged volumes read", reached.read, rounds / 2),
            ("damaged volumes written to", reached.written, written),
            ("changes made to them", reached.changes, changes),
        ] {
            if got < least {
                failures.push(format!("only {got} {what}, at least {least} expected"));
            }
        }
        ok &= report(format!("fs robustness: {fs} takes damaged volumes"), &failures);
    }
    Ok(ok)
}
