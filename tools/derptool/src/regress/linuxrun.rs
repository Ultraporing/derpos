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
            "cp WIN.EXE /mnt/x/usr/bin/win",
            "umount /mnt/x",
            "lsos",
            "linux -l hel",
            "linux hello size /etc/os-release",
            "linux hello distro",
            "linux nothing",
            "linux /etc/../../usr/bin/hello size /etc/os-release",
            "mount d1p1",
            "ls",
            "linux win",
            "linux hello procs",
            "linux hello unixsock",
            "linux hello sleep 1 &",
            "wait",
            "linux hello size /etc/os-release &",
            "wait",
            "linux hello tmpstat",
            "linux --listen hello lend 8091 &",
            "linux hello borrow 8091",
            "wait",
            "linux hello lend 8092 &",
            "linux hello borrow 8092",
            "wait"
        ],
    );
    r.check(
        "linux: the programs of an installed Linux are listed",
        o[11].contains("Test Linux 2") && o[11].contains("hello"),
    );
    r.check(
        "linux: a program is found by name and sees the system as its root, the current volume stays another",
        o[12].contains("/etc/os-release is ") && o[15].contains("/etc/os-release is "),
    );
    r.check(
        "linux: environment, devices, /proc/self, /tmp, socketpair, deep stack and a redirected child",
        ["env", "devices", "proc", "tmp", "socketpair", "stack", "child", "windows"]
            .iter()
            .all(|name| o[13].contains(&format!("{name} ok"))),
    );
    r.check("linux: an unknown program is named as such", o[14].contains("not a program of the installed Linux"));
    r.check("linux: the temporary folders of a run leave no trace on the volume", !o[17].contains("tmp"));
    r.check("linux: a Windows program is not started under a Linux root", o[18].contains("not one of this system"));
    r.check("linux: ps sees the processes of the run in /proc", o[19].contains("ps ok"));
    r.check(
        "linux: statfs and the mount list tell the volumes (df)",
        ["statfs ok", "access ok", "mounts ok", " / vfat ro"].iter().all(|w| o[19].contains(w)),
    );
    r.check(
        "linux: named Unix sockets in the system's /tmp",
        ["unix ok", "unix fork ok", "unix passing ok", "unix passing refused ok"].iter().all(|w| o[20].contains(w)),
    );
    r.check("linux: /tmp is there on a system volume without a tmp folder", o[25].contains("tmpstat ok"));
    let background: String = o.all().skip(21).take(4).cloned().collect();
    r.check(
        "linux: a program runs in the background with its system as its root",
        background.contains("sleeping 1 s")
            && background.contains("awake")
            && background.contains("/etc/os-release is "),
    );
    // the server reads the file while the client is in the foreground
    let shared: String = o.all().skip(26).take(3).cloned().collect();
    r.check(
        "loopback: a server started with --listen is reached by another run, which it serves meanwhile",
        shared.contains("borrow got PRETTY_NAME=\"Test Linux 2\"") && shared.contains("lend ok"),
    );
    let private: String = o.all().skip(29).take(3).cloned().collect();
    r.check(
        "loopback: without --listen no other run gets in",
        private.contains("borrow refused: true") && private.contains("lend: nobody came"),
    );
}
