//! `lsos`: installed systems found on the volumes (issue #74). A Windows and a Linux layout are written onto the
//! FAT32 volume of the test disk (only the marker files that the detection looks at); nothing is read but listings.

use super::*;

pub fn g_osdetect(r: &mut R) {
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
