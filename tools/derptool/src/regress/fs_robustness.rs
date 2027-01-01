//! fs-robustness: the kernel's btrfs, XFS, HFS+ and APFS drivers built for the host (tools/fshost) with the power
//! cut at every kind of write and with damaged and hostile volumes (issue #271). No QEMU.

use super::context::cargo_build;
use super::*;

pub(super) const CHECKS: &[&str] = &[
    "fs robustness: btrfs survives power cuts",
    "fs robustness: xfs survives power cuts",
    "fs robustness: xfs-1k survives power cuts",
    "fs robustness: xfs-2k survives power cuts",
    "fs robustness: xfs-split survives power cuts",
    "fs robustness: hfsplus survives power cuts",
    "fs robustness: hfsplus-journal survives power cuts",
    "fs robustness: btrfs cuts a file of many extents",
    "fs robustness: btrfs refuses before it cuts",
    "fs robustness: btrfs removes files despite damage",
    "fs robustness: xfs keeps folders within its limit",
    "fs robustness: xfs-1k keeps folders within its limit",
    "fs robustness: hfsplus refuses a misplaced journal",
    "fs robustness: hfsplus keeps its journal",
    "fs robustness: xfs refuses crafted volumes",
    "fs robustness: hfsplus refuses crafted volumes",
    "fs robustness: btrfs takes damaged volumes",
    "fs robustness: xfs takes damaged volumes",
    "fs robustness: xfs-1k takes damaged volumes",
    "fs robustness: hfsplus takes damaged volumes",
    "fs robustness: apfs takes damaged volumes",
    "fs robustness: xfs-parent survives power cuts",
    "fs robustness: xfs-parent takes damaged volumes",
    "fs robustness: btrfs reads a long file in pieces",
];

pub(super) fn g_fs_robustness(r: &mut R) {
    let root = project_root();
    cargo_build(&root, &r.tmp, "tools/fshost", &[]);
    let program = root.join("tools/fshost/target/release").join(format!("fshost{}", std::env::consts::EXE_SUFFIX));
    let out = command(&program, &r.tmp).arg("suite").output();
    let out = out.unwrap_or_else(|e| fatal(&format!("cannot run {}: {e}", program.display())));
    let text = String::from_utf8_lossy(&out.stdout);
    for name in CHECKS {
        let passed = text.lines().any(|l| l.strip_prefix("PASS ") == Some(name));
        r.check(name, passed);
    }
    if !out.status.success() {
        r.say(last_chars(&format!("{text}{}", String::from_utf8_lossy(&out.stderr)), 3000).to_string());
    }
}
