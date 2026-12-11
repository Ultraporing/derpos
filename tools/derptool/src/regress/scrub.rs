//! scrub: secure delete on DerpFS (#70). DerpFS is copy-on-write, so old copies stay in freed blocks. Checked on the
//! raw image bytes: rewrites of derpos.users and derpos.conf on DSystem leave only the live copy, the duress wipe
//! erases all free space of DSystem (also what an ordinary file left there), `Storage.SecureDelete` makes a folder
//! sensitive, and `scrub <volume>` erases the free space of a plain DerpFS volume while its files stay as they are.

use super::*;

const PW: &str = "hunter22";
const PIN: &str = "4711";
const DPW: &str = "panic-now";
const USER: &str = "user=zqmarkuser:";
const CONF: &str = "QZCONF-scrub-marker";
const LEFT: &str = "QZLEFT-ordinary-file";
const KEEP: &str = "QZKEEP-file-stays";
const GONE: &str = "QZGONE-file-removed";
const SECRET: &str = "QZSECRET-first-version";
const PLAIN: &str = "QZPLAIN-first-version";
/// Partition 2 of a mkdisk image starts here (mkdisk::LINUX_START, in bytes).
const SYSTEM_AT: usize = (2048 + 64 * 2048) * 512;

fn count(disk: &[u8], text: &str) -> usize {
    disk.windows(text.len()).filter(|w| *w == text.as_bytes()).count()
}

/// A host file of `len` bytes that holds `marker` once (larger than an inline item: it gets an extent).
fn marker_file(r: &R, name: &str, marker: &str, len: usize) -> PathBuf {
    let path = r.work.join(name);
    let mut data: Vec<u8> = (0..len).map(|i| b'a' + (i % 26) as u8).collect();
    data[100..100 + marker.len()].copy_from_slice(marker.as_bytes());
    let _ = fs::write(&path, data);
    path
}

fn derpfs_ok(r: &R, img: &Path) -> bool {
    let (code, out, _) = r.tool("mkderpfs", &["check".into(), s_(img), "2".into()]);
    code == 0 && out.contains("OK")
}

pub fn g_scrub(r: &mut R) {
    // DSystem: the sysdisk layout, with a marker in its derpos.conf
    let efi = r.build.join("esp").join("EFI").join("BOOT").join("BOOTX64.EFI");
    let conf = r.work.join("derpos.conf");
    // a key in it: a file of comments only is written anew by `settings save` (and the marker would go)
    let _ = fs::write(&conf, format!("# {CONF}\n[Clock]\nShowSeconds = no\n"));
    let sys = r.work.join("scrubsys.img");
    let _ = fs::remove_file(&sys);
    r.tool_ok("sysdisk", &[s_(&sys), s_(&efi), format!("{}=/derpos.conf", s_(&conf))]);
    let mut disk = r.ide_n("scrubsys.img", "s", 1, false);
    if let Some(last) = disk.last_mut() {
        last.push_str(",bootindex=0");
    }
    // a plain DerpFS volume (d1p2): one file stays, one is removed
    let plain = r.new_disk("scrubplain.img");
    let keep = marker_file(r, "keep.bin", KEEP, 9000);
    let gone = marker_file(r, "gone.bin", GONE, 9000);
    let adds = [format!("{}=/keep.bin", s_(&keep)), format!("{}=/gone.bin", s_(&gone))];
    let mut format = vec!["format".to_string(), s_(&plain), "2".into(), "--set-type".into()];
    adds.iter().for_each(|a| format.extend(["--add".to_string(), a.clone()]));
    r.tool_ok("mkderpfs", &format);
    let mut disks = disk.clone();
    disks.extend(r.ide_n("scrubplain.img", "p", 2, false));
    let luks = luks_disk(r, "scrubluks.img");
    disks.extend(r.ide_n(&base(&luks), "l", 3, false));

    // 1. accounts and settings rewritten several times; an ordinary file left behind on DSystem; on the plain
    // volume a file removed, a plain file and a SecureDelete file rewritten
    let mut s = Steps::default();
    s.typed("user add zqmarkuser", &[(NEW, PW), (AGAIN, PW)]);
    s.c("echo -");
    for name in ["zqfillone", "zqfilltwo"] {
        s.typed(&format!("user add {name}"), &[(NEW, PW), (AGAIN, PW)]);
        s.c("echo -");
    }
    s.login("zqmarkuser", PW);
    for value in ["yes", "no", "yes"] {
        s.c(&format!("settings set clock.seconds {value}"));
        s.c("settings save");
    }
    let bad_list = s.c("settings set secure_delete secret");
    let list = s.c("settings set secure_delete /secret");
    s.c("mount d1p2 -w");
    s.c("rm gone.bin");
    s.c("mkdir secret");
    s.c(&format!("write secret/note.txt {SECRET}"));
    s.c("write secret/note.txt second version");
    s.c(&format!("write plain.txt {PLAIN}"));
    s.c("write plain.txt second version");
    s.c("umount");
    s.c("mount DSystem -w");
    s.c(&format!("write zqleft.txt {LEFT}"));
    s.c("rm zqleft.txt");
    s.c("umount");
    let o = r.boot(disks.clone(), s.list);
    let sys1 = fs::read(&sys).unwrap_or_default();
    let plain1 = fs::read(&plain).unwrap_or_default();

    // 2. the plain volume scrubbed; on DSystem the duress password at the login prompt
    let mut s = Steps::default();
    s.login("zqmarkuser", PW);
    let refused = s.c("scrub d0p1");
    let scrub = s.c("scrub d1p2");
    s.c("mount d1p2");
    let kept = s.c("sum keep.bin");
    let note = s.c("cat secret/note.txt");
    s.c("umount");
    let set = s.typed(
        "duress set",
        &[("Account password: ", PW), ("Duress PIN: ", PIN), (AGAIN, PIN), ("Duress password: ", DPW), (AGAIN, DPW)],
    );
    s.c("echo -");
    // DSystem mounted read-write on this console when the wipe comes: it lets go of it first
    let mounted = s.c("mount DSystem -w");
    let wipe = s.typed("unlock d2p1", &[("Passphrase: ", DPW)]);
    let who = s.c("whoami");
    let path = s.c("settings path");
    let fsck = s.c("fsck d0p2");
    let p = r.boot(disks, s.list);
    let sys2 = fs::read(&sys).unwrap_or_default();
    let plain2 = fs::read(&plain).unwrap_or_default();
    let _ =
        fs::write(r.work.join("scrub.out.txt"), format!("{}\n====\n{}", o.0.join("\n----\n"), p.0.join("\n----\n")));
    let keep_data = fs::read(&keep).unwrap_or_default();
    let keep_sum = format!("{} bytes, sum {}", keep_data.len(), keep_data.iter().map(|&b| b as u32).sum::<u32>());
    // DSystem only: the kernel on the ESP has the bare word `duress=` in it
    let system_part = sys2.get(SYSTEM_AT..).unwrap_or_default();
    r.say(format!(
        "scrub: after the rewrites {} account and {} settings copies on DSystem",
        count(&sys1, USER),
        count(&sys1, CONF)
    ));

    r.check(
        "scrub: rewriting derpos.users and derpos.conf on DSystem leaves only the live copy",
        !sys1.is_empty() && count(&sys1, USER) == 1 && count(&sys1, CONF) == 1 && derpfs_ok(r, &sys),
    );
    r.check(
        "scrub: an ordinary file removed from DSystem and on a plain volume stays in the freed blocks",
        count(&sys1, LEFT) >= 1 && count(&plain1, GONE) >= 1 && count(&plain1, PLAIN) >= 1,
    );
    r.check(
        "scrub: Storage.SecureDelete takes absolute paths and erases the old copy of a file under them",
        o[bad_list].contains("up to 8 paths")
            && !o[list].contains("up to 8 paths")
            && count(&plain1, SECRET) == 0
            && count(&plain1, "second version") >= 1,
    );
    r.check(
        "scrub: scrub <volume> erases the free space of DerpFS, refuses others, the files stay",
        o[0].contains("user zqmarkuser added")
            && p[refused].contains("not DerpFS")
            && p[scrub].contains("free space erased")
            && count(&plain2, GONE) == 0
            && count(&plain2, PLAIN) == 0
            && count(&plain2, KEEP) == 1
            && p[note].contains("second version")
            && !keep_data.is_empty()
            && p[kept].contains(&keep_sum)
            && derpfs_ok(r, &plain),
    );
    r.check(
        "scrub: the duress wipe (DSystem mounted) erases all old copies on DSystem, which stays clean",
        p[set].contains("duress credentials set")
            && p[mounted].contains("read-write")
            && p[wipe].contains("wrong passphrase")
            && p[who].contains("no login")
            && p[path].contains("system volume DSystem")
            && p[fsck].contains("DerpFS clean")
            && !sys2.is_empty()
            && count(&sys2, "user=zq") == 0
            && count(&sys2, CONF) == 0
            && count(&sys2, LEFT) == 0
            && count(system_part, "duress=") == 0
            && derpfs_ok(r, &sys),
    );
}
