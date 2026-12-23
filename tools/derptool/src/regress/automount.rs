//! automount: the setting `Storage.Mount` mounts a volume when the shell starts.

use super::*;

pub fn g_automount(r: &mut R) {
    r.boot_stick("auto.img", "[Storage]\\nMount = d0p1\\n");
    let mut disks = r.u();
    disks.extend(sv![
        "-drive",
        "format=raw,file=auto.img,if=none,id=d1",
        "-device",
        "ide-hd,drive=d1,bus=ide.2,bootindex=0"
    ]);
    let o =
        r.boot(disks.clone(), steps!["pwd", "ls", "umount", "settings set Storage.Mount /etc", "settings get Storage"]);
    r.check("automount: the volume is there after the start", o[1].to_lowercase().contains("hello"));
    r.check("automount: only a volume name is accepted", o[4].contains("d0p1"));

    r.boot_stick("auto.img", "[Storage]\\nMount = d0p1 -w\\n");
    let o = r.boot(
        disks.clone(),
        steps![
            "mkdir AUTO",
            "ls",
            "settings set Storage.Mount none",
            "settings set Storage.Mount \"d0p1 -w\"",
            "umount",
            "settings save",
            "settings reset",
            "settings load",
            "settings get Storage"
        ],
    );
    let written = o[1].contains("AUTO");
    r.check("automount: -w mounts read-write and survives save and load", written && o[8].contains("d0p1 -w"));

    // a list (#38): every volume is mounted, the first is current, `mount <name>` switches without a new mount
    r.boot_stick("auto.img", "[Storage]\\nMount = d0p1 -w, d1p1\\n");
    let o = r.boot(
        disks,
        steps![
            "mount",
            "ls",
            "mount d1p1",
            "ls",
            "mount d0p1 -w",
            "ls",
            "umount d0p1",
            "mount",
            "settings set Storage.Mount \"a, b -w, d0p2\"",
            "settings get Storage.Mount",
            "settings set Storage.Mount \"a;b\"",
            "settings get Storage.Mount"
        ],
    );
    let lines = |s: &str| s.lines().filter(|l| l.contains("read-")).count();
    let hello = |s: &str| s.to_lowercase().contains("hello");
    r.check(
        "automount: a list mounts every volume, the first is current",
        o[0].contains("d0p1") && o[0].contains("[current]") && lines(&o[0]) == 2 && hello(&o[1]),
    );
    r.check(
        "automount: mount switches to a volume held in the background and back",
        o[3].contains("derpos.conf") && !o[3].contains("DEMO.ELF") && o[5].contains("DEMO.ELF"),
    );
    r.check(
        "automount: umount <volume> lets one go and the next one becomes current",
        o[6].contains("now on d1p1") && lines(&o[7]) == 1 && o[7].contains("d1p1") && o[7].contains("[current]"),
    );
    r.check(
        "automount: a list of up to 8 is accepted, another separator is not",
        o[9].contains("a, b -w, d0p2") && o[11].contains("a, b -w, d0p2"),
    );

    // mount points (#16) are set up at the start too; the volume without a path is the current one
    r.boot_stick("auto.img", "[Storage]\\nMount = d1p1 /mnt/boot, d0p1 -w\\n");
    let mut disks = r.u();
    disks.extend(r.ide_n("auto.img", "d1", 2, false));
    if let Some(device) = disks.last_mut() {
        *device += ",bootindex=0";
    }
    let o = r.boot(
        disks,
        steps![
            "mount",
            "ls /mnt/boot",
            "ls",
            "settings set Storage.Mount \"d0p1, d1p1 /mnt/../\"",
            "settings get Storage.Mount",
            "settings set Storage.Mount \"d0p1, d1p1 /mnt/b -w\"",
            "settings get Storage.Mount"
        ],
    );
    r.check(
        "automount: an entry with a path becomes a mount point at the start, a bad path is refused",
        o[0].contains("d1p1 at /mnt/boot")
            && o[0].lines().any(|l| l.contains("d0p1") && l.contains("[current]"))
            && o[1].contains("derpos.conf")
            && hello(&o[2])
            && o[4].contains("d1p1 /mnt/boot")
            && o[6].contains("d0p1, d1p1 /mnt/b -w"),
    );
}
