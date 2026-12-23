//! `linux <program>`: a program of an installed Linux, with that system as its root (#28). The system is laid out on
//! the FAT32 volume of a second test disk (`/etc/os-release` and the static musl test program in `/usr/bin`).

use super::*;

pub fn linux_programs(r: &mut R) {
    let disk = r.new_disk("lx1.img");
    let mut extra = r.u();
    extra.extend(r.ide_n(&base(&disk), "d1", 2, false));
    let o = r.boot(
        extra,
        steps![
            "mount d1p1 -w",
            "mkdir etc",
            "write etc/os-release PRETTY_NAME=\"Test Linux 2\"\\n",
            "mkdir usr",
            "mkdir usr/bin",
            "mount d0p1",
            "mount d1p1 /mnt/x -w",
            "cp musl.elf /mnt/x/usr/bin/hello",
            "umount /mnt/x",
            "lsos",
            "linux -l hel",
            "linux hello size /etc/os-release",
            "linux hello distro",
            "linux nothing",
            "linux /etc/../../usr/bin/hello size /etc/os-release",
            "mount d1p1",
            "ls"
        ],
    );
    r.check(
        "linux: the programs of an installed Linux are listed",
        o[10].contains("Test Linux 2") && o[10].contains("hello"),
    );
    r.check(
        "linux: a program is found by name and sees the system as its root, the current volume stays another",
        o[11].contains("/etc/os-release is ") && o[14].contains("/etc/os-release is "),
    );
    r.check(
        "linux: environment, devices, /proc/self, /tmp, socketpair, deep stack and a redirected child",
        ["env", "devices", "proc", "tmp", "socketpair", "stack", "child"]
            .iter()
            .all(|name| o[12].contains(&format!("{name} ok"))),
    );
    r.check("linux: an unknown program is named as such", o[13].contains("not a program of the installed Linux"));
    r.check("linux: the temporary folders of a run leave no trace on the volume", !o[16].contains("tmp"));
}
