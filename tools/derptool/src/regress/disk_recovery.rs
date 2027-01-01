//! AHCI and NVMe recover from a failed or hung command: QEMU's blkdebug fails single requests, and an I/O limit of
//! one byte per second leaves a write unanswered until the driver's timeout.

use super::*;

/// The image byte at which the file that starts with `mark` lies, as a sector number.
fn sector_of(path: &Path, mark: &[u8]) -> usize {
    let image = fs::read(path).unwrap_or_else(|e| fatal(&format!("{}: {e}", path.display())));
    let at = image.windows(mark.len()).position(|w| w == mark);
    at.unwrap_or_else(|| fatal("marker not in the disk image")) / 512
}

fn holds(path: &Path, text: &str) -> bool {
    fs::read(path).is_ok_and(|image| image.windows(text.len()).any(|w| w == text.as_bytes()))
}

/// A blkdebug drive over `file`; each rule is (request type, one time only, the sector it must touch).
fn faulty(file: &str, node: &str, rules: &[(&str, bool, Option<usize>)]) -> String {
    let mut out = format!("driver=blkdebug,node-name={node},image.driver=file,image.filename={file}");
    for (i, (kind, once, sector)) in rules.iter().enumerate() {
        let rule = format!(",inject-error.{i}");
        out += &format!("{rule}.event=none{rule}.iotype={kind}{rule}.errno=5");
        out += &format!("{rule}.once={}", if *once { "on" } else { "off" });
        if let Some(s) = sector {
            out += &format!("{rule}.sector={s}");
        }
    }
    out
}

fn one_kind(r: &mut R, kind: &str) {
    // d0: single failures and one bad place; d1: one failing flush; d2: a write that hangs
    let disks: Vec<PathBuf> = (0..3).map(|i| r.work.join(format!("{kind}{i}.img"))).collect();
    let once = r.work.join("once.txt");
    let bad = r.work.join("bad.bin");
    let _ = fs::write(&once, "ONCE-UNREADABLE but read at the second try\n");
    // the bad place lies in the middle of a large file, far from everything else
    let mut data = vec![b'.'; 1 << 20];
    data[1 << 19..][..10].copy_from_slice(b"BAD-SECTOR");
    let _ = fs::write(&bad, &data);
    for d in &disks {
        let _ = fs::remove_file(d);
    }
    let files = [format!("ONCE.TXT={}", once.display()), format!("BAD.BIN={}", bad.display())];
    r.tool_ok("mkdisk", &[s_(&disks[0]), files[0].clone(), files[1].clone()]);
    r.tool_ok("mkdisk", &[s_(&disks[1])]);
    r.tool_ok("mkdisk", &[s_(&disks[2])]);

    let rules = [
        ("write", true, None),
        ("read", true, Some(sector_of(&disks[0], b"ONCE-UNREADABLE"))),
        ("read", false, Some(sector_of(&disks[0], b"BAD-SECTOR"))),
    ];
    let mut extra = sv![
        "-blockdev",
        faulty(&base(&disks[0]), "a", &rules),
        "-blockdev",
        faulty(&base(&disks[1]), "b", &[("flush", true, None)]),
        "-drive",
        format!("format=raw,file={},if=none,id=slow", base(&disks[2]))
    ];
    for (i, drive) in ["a", "b", "slow"].iter().enumerate() {
        extra.push("-device".into());
        extra.push(match kind {
            "nvme" => format!("nvme,drive={drive},serial=derp{i}"),
            _ => format!("ide-hd,drive={drive},bus=ide.{}", i + 1),
        });
    }
    let mut steps = steps![
        "mount d0p1 -w",
        "write new.txt written on the second try",
        "cat once.txt",
        "sha256 bad.bin",
        "write later.txt the drive is still there",
        "cat later.txt",
        "mount d1p1 -w",
        "write lost.txt x",
        "write kept.txt after the failed flush",
        "mount d2p1 -w",
        "write early.txt x"
    ];
    // one byte per second for writes: the next one stays out. After the driver's 30 seconds the limit goes away.
    steps.extend([
        Step::M("block_set_io_throttle slow 0 0 1 0 0 0".into()),
        Step::N(b"write late.txt written after a timeout\r".to_vec()),
        Step::W(45.0),
        Step::M("block_set_io_throttle slow 0 0 0 0 0 0".into()),
        Step::U("derp> ", 120.0),
        Step::C("cat late.txt".into()),
    ]);
    let o = r.boot(extra, steps);

    let written = o[1].contains("failed") && !o[1].contains("I/O error") && holds(&disks[0], "on the second try");
    r.check(&format!("{kind} recovery: a write that fails once is repeated and arrives"), written);
    r.check(
        &format!("{kind} recovery: a read that fails once is repeated"),
        o[2].contains("but read at the second try"),
    );
    r.check(
        &format!("{kind} recovery: a bad sector fails its read only, the drive stays"),
        o[3].contains("I/O error") && o[5].contains("the drive is still there") && !o[5].contains("disabled"),
    );
    r.check(
        &format!("{kind} recovery: a failed flush is reported, not repeated"),
        o[7].contains("I/O error") && !o[8].contains("I/O error") && holds(&disks[1], "after the failed flush"),
    );
    // the hung write and the `cat` after it are one output
    let (write, read) = o[11].split_once("cat late.txt").unwrap_or_default();
    r.check(
        &format!("{kind} recovery: a hung write is reset and repeated"),
        write.contains("timed out") && !o[11].contains("I/O error") && read.contains("written after a timeout"),
    );
    let sound = disks.iter().all(|d| r.disk_ok(d)) && holds(&disks[2], "written after a timeout");
    r.check(&format!("{kind} recovery: the file systems are sound afterwards"), sound);
    if !(written && sound && write.contains("timed out")) {
        r.say((0..12).map(|i| o[i].clone()).collect::<Vec<_>>().join("\n---\n"));
    }
}

pub fn g_disk_recovery(r: &mut R) {
    one_kind(r, "ahci");
    one_kind(r, "nvme");
}
