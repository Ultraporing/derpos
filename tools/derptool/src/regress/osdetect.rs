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
            "mount d0p1",
            "lsos"
        ],
    );
    r.check("lsos: Linux is found and named from os-release", l[4].contains("Test Linux 1"));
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
            "cmd:umount",
            "type:gui trace",
            "wait:2",
            "move:740,150",
            "click",
            "expect:gui: explorer mounted d0p1 FAT32 ro",
        ],
    );
    r.check("desktop explorer: a detected system is listed above the drives and a click mounts its drive", ok);
}
