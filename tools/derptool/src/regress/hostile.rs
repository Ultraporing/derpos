//! A FAT32 stick made to mislead: a folder that is the root again, and a name with a `/` in it.

use super::util::{command, fatal, s_};
use super::*;
use std::fs;
use std::path::Path;

/// Writes `hostile.img` into the work folder.
pub fn make_hostile_disk(tmp: &Path, work: &Path) {
    let image = work.join("hostile.img");
    let file = work.join("hostile.txt");
    let _ = fs::write(&file, "still here\n");
    let _ = fs::remove_file(&image);
    let exe = std::env::current_exe().unwrap_or_else(|_| fatal("cannot find derptool itself"));
    let mut args = vec![s_(&image)];
    for name in ["KEEP.TXT", "LOOPDIR", "sub^inner.txt"] {
        args.push(format!("{name}={}", file.display()));
    }
    let out = command(&exe, tmp).arg("mkdisk").args(&args).output().unwrap_or_else(|e| fatal(&format!("mkdisk: {e}")));
    if !out.status.success() {
        fatal(&format!("mkdisk (hostile) failed: {}", String::from_utf8_lossy(&out.stderr)));
    }
    let mut data = fs::read(&image).unwrap_or_else(|e| fatal(&format!("cannot read hostile.img: {e}")));
    let find = |data: &[u8], what: &[u8]| {
        data.windows(what.len()).position(|w| w == what).unwrap_or_else(|| fatal("hostile.img: entry not found"))
    };
    // LOOPDIR: a folder whose first cluster is 0, which means the root
    let entry = find(&data, b"LOOPDIR    ");
    data[entry + 11] = 0x10;
    for at in [20, 21, 26, 27, 28, 29, 30, 31] {
        data[entry + at] = 0;
    }
    // the long name "sub^inner.txt" gets a slash
    let caret = find(&data, b"b\0^\0i\0");
    data[caret + 2] = b'/';
    fs::write(&image, data).unwrap_or_else(|e| fatal(&format!("cannot write hostile.img: {e}")));
}

pub fn g_hostile(r: &mut R) {
    let mut p = Plan::default();
    let steps =
        p.add(steps!["mount d0p1 -w", "ls", "rm -r loopdir", "ls", "cat KEEP.TXT", "cp -r loopdir copy", "echo alive"]);
    let _ = fs::copy(r.udisk.with_file_name("hostile.img"), r.work.join("hostile.img"));
    // 34 folders in each other: more than a walk goes into
    let mut nested = steps!["mkdir n", "write n/keep.txt first"];
    let mut path = String::from("n");
    for _ in 0..33 {
        path += "/n";
        nested.push(Step::from(format!("mkdir {path}")));
    }
    nested.extend(steps!["rm -r n", "cp -r n m", "ls", "cat n/keep.txt"]);
    let deep = p.add(nested);
    let all = r.boot(r.ide("hostile.img", false), p.steps);
    checks(r, &all.seg(steps));
    let o = all.seg(deep);
    r.check(
        "hostile disk: folders nested too deep are neither removed nor copied, not even in part",
        o[35].contains("too deep")
            && o[36].contains("too deep")
            && !o[37].lines().any(|l| l.trim_end().ends_with(" m"))
            && o[38].contains("first"),
    );
}

fn checks(r: &mut R, o: &Outs) {
    r.check("hostile disk: a name with a slash is not listed", o[1].contains("KEEP.TXT") && !o[1].contains("sub/"));
    r.check(
        "hostile disk: removing a folder that is the root again keeps the other files",
        o[3].contains("KEEP.TXT") && o[4].contains("still here") && o[6].contains("alive"),
    );
}
