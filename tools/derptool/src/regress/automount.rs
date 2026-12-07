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
        disks,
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
}
