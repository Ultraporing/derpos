//! `lsos`: installed systems found on the volumes (issue #74). A Windows and a Linux layout are written onto the
//! FAT32 volume of the test disk (only the marker files that the detection looks at); nothing is read but listings.

use super::*;

pub fn g_osdetect(r: &mut R) {
    super::linuxrun::linux_programs(r);
    shell_mounts(r);
    explorer_mounts(r);
    full_target(r);
    remounted_points(r);
    let (a, b) = (r.new_disk("os1.img"), r.new_disk("os2.img"));
    let w = r.boot(
        r.ide_n(&base(&a), "a0", 0, false),
        steps![
            "lsos",
            "mount d0p1 -w",
            "mkdir Windows",
            "mkdir Windows/System32",
            "mkdir Windows/System32/config",
            "write Windows/System32/ntoskrnl.exe x",
            "write Windows/System32/config/SYSTEM x",
            "mount d0p1",
            "lsos"
        ],
    );
    r.check("lsos: a disk without a system reports none", w[0].contains("no other operating system"));
    r.check("lsos: Windows is found by its kernel and SYSTEM hive", w[8].contains("Windows") && w[8].contains("d0p1"));
    let l = r.boot(
        r.ide_n(&base(&b), "a0", 0, false),
        steps![
            "mount d0p1 -w",
            "mkdir etc",
            "write etc/os-release PRETTY_NAME=\"Test Linux 1\"\\n",
            "write etc/fstab LABEL=DERPTEST /data vfat defaults 0 0\\n",
            "mount d0p1",
            "lsos"
        ],
    );
    r.check("lsos: Linux is found and named from os-release", l[5].contains("Test Linux 1"));
    r.check("lsos: the mounts of its fstab name the volume by label", l[5].contains("/data: d0p1"));
    // a program names another volume as /@<id>/...: mounted read-only the first time, the current volume stays
    let c = r.new_disk("os3.img");
    let mut extra = r.u();
    extra.extend(r.ide_n(&base(&c), "d1", 2, false));
    let p = r.boot(
        extra,
        steps![
            "mount d1p1 -w",
            "write routed.txt from-d1",
            "mount d0p1",
            "run demo.elf cat /@d1p1/routed.txt",
            "mount",
            "run demo.elf cat /@d1p1/routed.txt",
            "run demo.elf cat /@d7p7/routed.txt",
            "run demo.elf copy hello.txt /@d1p1/new.txt",
            "mount d1p1",
            "ls",
            // mount points (#16): d1p1 sits at /mnt/x, the current volume stays d0p1
            "mount d0p1",
            "mount d1p1 /mnt/x",
            "run demo.elf cat /mnt/x/routed.txt",
            "run demo.elf cat /mnt/x/../x/routed.txt",
            "run demo.elf cat /mnt/x/../../routed.txt",
            "mount d1p1 /mnt/y -w",
            "mount d1p1 /mnt/x",
            "mount d1p1 /",
            "mount",
            "umount /mnt/x",
            "run demo.elf cat /mnt/x/routed.txt",
            // the point goes with the volume: unmounted (it was current) and mounted again, the old point is dead
            "mount d1p1 /mnt/x",
            "run demo.elf cat /mnt/x/routed.txt",
            "mount d1p1",
            "umount d1p1",
            "mount d1p1 -w",
            "run demo.elf cat /mnt/x/routed.txt"
        ],
    );
    r.check(
        "programs: a /@volume/ path reaches another volume, mounted read-only on first use, the current one stays",
        p[3].contains("from-d1") && p[4].contains("d1p1") && p[4].contains("d0p1") && p[5].contains("from-d1"),
    );
    r.check(
        "programs: a volume that is not there is refused, and a path through /@volume/ cannot write a read-only volume",
        !p[6].contains("from-d1") && !p[9].contains("new.txt"),
    );
    r.check(
        "mount points: a program reaches a volume through its mount point, .. cannot leave it",
        p[12].contains("from-d1") && p[13].contains("from-d1") && !p[14].contains("from-d1"),
    );
    r.check(
        "mount points: the other way, a taken path and the root are refused, mount lists the point, umount detaches it",
        p[15].contains("other way")
            && p[16].contains("already")
            && p[17].contains("cannot be a mount point")
            && p[18].contains("d1p1 at /mnt/x")
            && !p[20].contains("from-d1"),
    );
    r.check(
        "mount points: the points of a volume go when it is unmounted, a later mount is not reachable through them",
        p[22].contains("from-d1") && !p[26].contains("from-d1"),
    );
    // the explorer lists the system above the drives; a click on it mounts its drive (the first row is at y=150)
    let (ok, _) = r.gui(
        "gui",
        None,
        &[
            "cmd:mount d0p1 -w",
            "cmd:mkdir Windows",
            "cmd:mkdir Windows/System32",
            "cmd:mkdir Windows/System32/config",
            "cmd:write Windows/System32/ntoskrnl.exe x",
            "cmd:write Windows/System32/config/SYSTEM x",
            "cmd:mkdir Users",
            "cmd:mkdir Users/Anna",
            "cmd:mkdir Users/Bob",
            "cmd:umount",
            "type:gui trace",
            "wait:2",
            "move:740,150",
            "click",
            "expect:gui: explorer mounted d0p1 FAT32 ro",
            // right button on the system: the users of that Windows; the entry picked becomes the default user
            "move:740,150",
            "rclick",
            "expect:gui: system menu Windows",
            "expect:Use Bob",
            "move:760,182",
            "click",
            "expect:gui: system Windows runs programs as Bob",
        ],
    );
    r.check("desktop explorer: a detected system is listed above the drives and a click mounts its drive, a right click picks the user", ok);
}

/// The shell's file commands follow mount points (#16): d1p1 sits at /mnt/x (and once at /alias, being current too).
fn shell_mounts(r: &mut R) {
    let c = r.new_disk("os4.img");
    let mut extra = r.u();
    extra.extend(r.ide_n(&base(&c), "d1", 2, false));
    let mut all: Vec<Step> = Vec::new();
    let mut s = |line: &str| {
        all.push(Step::from(line.to_string()));
        all.len() - 1
    };
    for line in
        ["mount d1p1 -w", "mkdir sub", "write sub/a.txt from-d1", "write derpos.conf secret-d1", "mount d0p1 -w"]
    {
        s(line);
    }
    s("mount d1p1 /mnt/x -w");
    let (root, mnt, sub) = (s("ls /"), s("ls /mnt"), s("ls /mnt/x/sub"));
    s("cd /mnt/x/sub");
    let (pwd, cat, up) = (s("pwd"), s("cat a.txt"), s("cat ../../../mnt/x/sub/a.txt"));
    let find = s("find / a.txt");
    s("echo redirected > red.txt");
    s("write -a red.txt appended");
    s("cd /");
    let private = s("run demo.elf cat /mnt/x/derpos.conf");
    s("cp /mnt/x/sub/a.txt P1.TXT");
    s("cp -r /mnt/x/sub PTREE");
    let copied = (s("cat P1.TXT"), s("cat PTREE/a.txt"));
    s("mv P1.TXT /mnt/x");
    s("mv PTREE /mnt/x/moved");
    let moved = (s("ls /"), s("cat /mnt/x/P1.TXT"), s("cat /mnt/x/moved/a.txt"));
    s("write BIG.BIN start");
    s("truncate BIG.BIN 3000000");
    s("poke BIG.BIN 2500000 marker");
    let sum = s("crc32 BIG.BIN");
    s("mv BIG.BIN /mnt/x/BIG.BIN");
    let big = (s("crc32 /mnt/x/BIG.BIN"), s("ls /"));
    let refused = (s("rm -r /mnt"), s("rm -r /mnt/x"), s("mv /mnt/x /y"), s("cat /mnt/x/sub/a.txt"));
    s("cd /mnt/x/sub");
    s("umount /mnt/x");
    let (after, gone) = (s("pwd"), s("ls /mnt/x"));
    // the same volume by itself: what the mount point wrote is there
    s("mount d1p1 -w");
    let itself = s("cat sub/red.txt");
    // current and at a mount point at once: a file is not moved onto itself
    s("mount d1p1 /alias -w");
    s("mv sub/a.txt /alias/sub/A.TXT"); // refused or a new spelling, but never lost
    let respelled = s("cat sub/a.txt");
    let onto = (s("mv sub/a.txt /alias/sub/a.txt"), s("cp -r / /alias/sub/deep"), s("cat sub/a.txt"));
    // read-only: nothing is written, a move leaves no copy
    s("umount d1p1");
    s("mount d1p1 /ro");
    let ro =
        (s("write /ro/new.txt x"), s("mv /ro/sub/a.txt P2.TXT"), s("cat P2.TXT"), s("ls /ro"), s("cat /ro/sub/a.txt"));
    let o = r.boot(extra, all);
    r.check(
        "mount points: ls shows them in their parent folder, cd, pwd, cat and find follow them",
        o[root].contains("mnt")
            && o[mnt].contains("<DIR>")
            && o[mnt].contains('x')
            && o[sub].contains("a.txt")
            && o[pwd].contains("/mnt/x/sub")
            && o[cat].contains("from-d1")
            && o[up].contains("from-d1")
            && o[find].contains("/mnt/x/sub/a.txt"),
    );
    r.check(
        "mount points: redirection and write -a go to the mounted volume",
        o[itself].contains("redirected") && o[itself].contains("appended"),
    );
    r.check(
        "mount points: DerpOS's own files on a mounted volume stay closed to programs",
        !o[private].contains("secret-d1"),
    );
    r.check(
        "mount points: cp and mv work across volumes, files, folders and a file of 3 MB",
        o[copied.0].contains("from-d1")
            && o[copied.1].contains("from-d1")
            && !o[moved.0].contains("P1.TXT")
            && !o[moved.0].contains("PTREE")
            && o[moved.1].contains("from-d1")
            && o[moved.2].contains("from-d1")
            && crc(&o[sum]).is_some()
            && crc(&o[sum]) == crc(&o[big.0])
            && !o[big.1].contains("BIG.BIN"),
    );
    r.check(
        "mount points: rm -r and mv of a mount point or a folder above it are refused, the volume keeps its files",
        o[refused.0].contains("mounted there")
            && o[refused.1].contains("mounted there")
            && o[refused.2].contains("mounted there")
            && o[refused.3].contains("from-d1"),
    );
    r.check(
        "mount points: umount puts a shell that stands in the mount point back to the root",
        !o[after].contains("/mnt") && o[after].contains('/') && !o[gone].contains("sub"),
    );
    r.check(
        "mount points: a volume that is current and at a mount point: nothing is moved or copied onto itself",
        o[respelled].contains("from-d1")
            && o[onto.0].contains("onto itself")
            && o[onto.1].contains("into itself")
            && o[onto.2].contains("from-d1"),
    );
    r.check(
        "mount points: a read-only one takes no writes, and a move from it leaves no copy",
        o[ro.0].contains("error")
            && o[ro.1].contains("read-only")
            && !o[ro.2].contains("from-d1")
            && !o[ro.3].contains("new.txt")
            && o[ro.4].contains("from-d1"),
    );
}

/// The checksum in the output of `crc32`.
fn crc(text: &str) -> Option<&str> {
    text.split_whitespace().find(|w| w.len() == 8 && w.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// The explorer shows a mount point as a folder and opens it: the only volume of the test disk that has files is
/// current and attached at /amnt too.
fn explorer_mounts(r: &mut R) {
    let udisk = r.udisk.clone();
    let (ok, _) = r.gui(
        "guimnt",
        Some(&udisk),
        &[
            "cmd:mount d0p1",
            "cmd:mount d0p1 /amnt",
            "type:gui trace",
            "wait:2",
            "expect:gui: explorer dir /: ",
            "expect:amnt",
            // the first row of the listing (folders come first): a click selects, the next one opens
            "move:900,174",
            "click",
            "wait:1",
            "click",
            "expect:gui: explorer dir /amnt: ",
            "expect:HELLO.TXT",
            // the terminal that opened with the desktop has the mount point too
            "move:300,300",
            "click",
            "type:sum /amnt/HELLO.TXT",
            "expect:18 bytes, sum",
        ],
    );
    r.check(
        "desktop explorer: a mount point is listed as a folder and opens the mounted volume, a terminal has it too",
        ok,
    );
}

/// Copies to a volume without room: nothing half written stays, and the file that was there is whole.
fn full_target(r: &mut R) {
    let fat = r.new_disk("os5.img");
    let ex = r.work.join("os5ex.img");
    make_exfat_disk(&ex);
    let mut extra = r.u();
    extra.extend(r.ide_n(&base(&fat), "d1", 2, false));
    extra.extend(r.ide_n(&base(&ex), "d2", 3, false));
    let mut all: Vec<Step> = Vec::new();
    let mut s = |line: &str| {
        all.push(Step::from(line.to_string()));
        all.len() - 1
    };
    for line in ["mount d0p1 -w", "mount d1p1 /fat -w", "mount d2p1 /ex -w", "write BIG.BIN start"] {
        s(line);
    }
    for line in ["truncate BIG.BIN 3000000", "poke BIG.BIN 2500000 marker", "write /fat/OLD.TXT old-one"] {
        s(line);
    }
    let sum = s("crc32 BIG.BIN");
    s("write /fat/FILL.BIN x");
    s("truncate /fat/FILL.BIN 62000000");
    s("cp BIG.BIN /fat/B1.BIN");
    let fat = (s("cp BIG.BIN /fat/OLD.TXT"), s("cp BIG.BIN /fat/B2.BIN"), s("mv BIG.BIN /fat/OLD.TXT"));
    let fat_after = (s("ls /fat"), s("cat /fat/OLD.TXT"), s("crc32 BIG.BIN"));
    s("rm /fat/FILL.BIN");
    s("cp BIG.BIN /fat/OLD.TXT");
    let replaced = (s("crc32 /fat/OLD.TXT"), s("ls /fat"));
    // exFAT has no rename here: a new name is written directly, an existing file is replaced by the driver
    s("write /ex/old.txt old-one");
    for n in 1..=30 {
        s(&format!("cp BIG.BIN /ex/b{n}.bin"));
    }
    let ex_steps = (s("cp BIG.BIN /ex/last.bin"), s("cp BIG.BIN /ex/old.txt"), s("ls /ex"), s("cat /ex/old.txt"));
    s("umount");
    let o = r.boot(extra, all);
    r.check(
        "copy to a full FAT32 volume: no half file, the old file and the source stay, with room it is replaced",
        o[fat.0].contains("error")
            && o[fat.1].contains("error")
            && o[fat.2].contains("error")
            && o[fat_after.0].contains("B1.BIN")
            && !o[fat_after.0].contains("B2.BIN")
            && !o[fat_after.0].contains("DERPC")
            && o[fat_after.1].contains("old-one")
            && crc(&o[sum]).is_some()
            && crc(&o[fat_after.2]) == crc(&o[sum])
            && crc(&o[replaced.0]) == crc(&o[sum])
            && !o[replaced.1].contains("DERPC"),
    );
    let problem = exfat_disk_problem(&ex);
    r.check(
        "copy to a full exFAT volume: no half file, the old file stays, no cluster is lost",
        o[ex_steps.0].contains("error")
            && o[ex_steps.1].contains("error")
            && o[ex_steps.2].contains("b1.bin")
            && !o[ex_steps.2].contains("last.bin")
            && o[ex_steps.3].contains("old-one")
            && problem.is_none(),
    );
}

/// A volume that changes from read-only to read-write keeps its mount points, one that was unmounted does not.
fn remounted_points(r: &mut R) {
    let c = r.new_disk("os6.img");
    let mut extra = r.u();
    extra.extend(r.ide_n(&base(&c), "d1", 2, false));
    let o = r.boot(
        extra,
        steps![
            "mount d1p1 -w",
            "write here.txt from-d1",
            "mount d0p1",
            "mount d1p1 /mnt/x",
            "write /mnt/x/a.txt x",
            "mount d1p1 -w",
            "mount",
            "write /mnt/x/a.txt written",
            "cat a.txt",
            "umount d1p1",
            "mount d1p1 -w",
            "mount",
            "cat /mnt/x/here.txt"
        ],
    );
    r.check(
        "mount points: a volume mounted again read-write keeps them, after umount they are gone",
        o[4].contains("error")
            && o[6].contains("d1p1 at /mnt/x")
            && o[8].contains("written")
            && !o[11].contains("at /mnt/x")
            && !o[12].contains("from-d1"),
    );
}
