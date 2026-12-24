//! system: the layout of #62. The disk is made by `derptool sysdisk` (no QEMU): a FAT32 ESP with only the loader and
//! the DerpFS system volume DSystem with derpos.conf. Settings and accounts are kept on DSystem across a restart,
//! the ESP keeps its boot file guard, a damaged DSystem leaves the system read-only and closed, and corrupted DerpFS
//! volumes are hostile input that may not bring the kernel down. The old layout (everything on the ESP) is what the
//! volumes, login, automount and autostart groups use.

use super::*;

const PW: &str = "hunter22";
/// Partition 2 of a mkdisk image starts here (mkdisk::LINUX_START, in bytes).
const SYSTEM_AT: usize = (2048 + 64 * 2048) * 512;
const BS: usize = 4096;

pub(super) fn read_img(path: &Path) -> Vec<u8> {
    fs::read(path).unwrap_or_else(|e| fatal(&format!("cannot read {}: {e}", path.display())))
}

pub(super) fn write_img(path: &Path, img: &[u8]) {
    fs::write(path, img).unwrap_or_else(|e| fatal(&format!("cannot write {}: {e}", path.display())));
}

fn le64(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap_or([0; 8]))
}

/// The root node block of the newest superblock of the DerpFS at byte `part` of the image.
fn root_block(img: &[u8], part: usize) -> u64 {
    let sb = |s: usize| &img[part + (1 + s) * BS..part + (2 + s) * BS];
    let newest = if &sb(1)[32..38] == b"DerpFS" && le64(sb(1), 16) > le64(sb(0), 16) { 1 } else { 0 };
    le64(sb(newest), 80)
}

/// Seeded damage (own xorshift, so a failure can be repeated): `flips` bytes in the blocks after the bitmaps.
fn flip_bytes(img: &mut [u8], part: usize, blocks: usize, seed: u64, flips: usize) {
    let mut x = seed | 1;
    for _ in 0..flips {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        let at = part + 18 * BS + (x as usize % ((blocks - 18) * BS));
        img[at] ^= 1 << (x >> 59 & 7);
    }
}

/// A device line of `ide_n` with the boot index added.
pub(super) fn booting(mut args: Vec<String>) -> Vec<String> {
    if let Some(last) = args.last_mut() {
        last.push_str(",bootindex=0");
    }
    args
}

pub fn g_system(r: &mut R) {
    let efi = r.build.join("esp").join("EFI").join("BOOT").join("BOOTX64.EFI");
    let conf = r.work.join("derpos.conf");
    write_img(&conf, b"# on DSystem\n");
    let img = r.work.join("sys.img");
    let _ = fs::remove_file(&img);
    r.tool_ok("sysdisk", &[s_(&img), s_(&efi), format!("{}=/derpos.conf", s_(&conf))]);
    let disk = booting(r.ide_n("sys.img", "s", 1, false));

    // 1. the first start: everything goes to DSystem
    let mut s = Steps::default();
    let path = s.c("settings path");
    let lsblk = s.c("lsblk");
    s.c("settings set clock.seconds yes");
    let save = s.c("settings save");
    let add = s.typed("user add alice", &[(NEW, PW), (AGAIN, PW)]);
    s.login("alice", PW);
    let mount = s.c("mount DSystem -w");
    let ls = s.c("ls");
    let rm_conf = s.c("rm derpos.conf");
    s.c("umount");
    s.c("mount d0p1 -w");
    let rm_efi = s.c("rm EFI/BOOT/BOOTX64.EFI");
    let esp_ls = s.c("ls");
    s.c("umount");
    let fsck = s.c("fsck d0p2");
    let mkfs = s.c("mkfs d0p2 --force");
    let eject = s.c("eject d0");
    let o = r.boot(disk.clone(), s.list);
    r.check(
        "system: DSystem on the boot disk holds the settings, lsblk names it",
        o[path].contains("system volume DSystem (d0p2)")
            && o[lsblk].contains("DSystem")
            && o[lsblk].contains("[system volume]"),
    );
    r.check(
        "system: settings save and user add write DSystem",
        o[save].contains("on the system volume DSystem") && !o[add].contains("cannot be written"),
    );
    r.check(
        "system: mounted as DSystem, its own files guarded",
        o[mount].contains("mounted d0p2 (DerpFS) read-write, named DSystem")
            && o[ls].contains("derpos.conf")
            && o[ls].contains("derpos.users")
            && o[rm_conf].contains("a boot file"),
    );
    r.check(
        "system: the ESP holds only the loader and keeps its boot file guard",
        o[rm_efi].contains("a boot file") && !o[esp_ls].contains("derpos.conf") && !o[esp_ls].contains("derpos.users"),
    );
    r.check(
        "system: fsck checks DSystem, mkfs and eject refuse it",
        o[fsck].contains("DerpFS clean")
            && o[mkfs].contains("holds the system")
            && o[eject].contains("cannot be ejected"),
    );
    let (code, out, _) = r.tool("mkderpfs", &["check".into(), s_(&img), "2".into()]);
    let got = r.work.join("got.conf");
    let (_, listed, _) = r.tool("mkderpfs", &["ls".into(), s_(&img), "2".into()]);
    r.tool("mkderpfs", &["get".into(), s_(&img), "2".into(), "/derpos.conf".into(), s_(&got)]);
    let saved = fs::read_to_string(&got).unwrap_or_default();
    r.check(
        "system: DSystem is clean after the writes, with the settings and the accounts",
        code == 0 && out.contains("OK") && saved.contains("ShowSeconds = yes") && listed.contains("derpos.users"),
    );

    // 2. the next start: kept
    let mut s = Steps::default();
    let seconds = s.c("settings get clock.seconds");
    let closed = s.c("mount d0p1");
    let login = s.login("alice", PW);
    let list = s.c("user list");
    let o = r.boot(disk.clone(), s.list);
    r.check(
        "system: settings and accounts on DSystem survive a restart",
        o[seconds].contains("yes")
            && o[closed].contains("login required")
            && o[login].contains("alice")
            && o[list].contains("alice"),
    );

    // 3. damaged: both superblocks broken, then a broken root node; read-only and closed, with a clear message
    let mut damaged = read_img(&img);
    for slot in 1..=2 {
        damaged[SYSTEM_AT + slot * BS + 200] ^= 0x55;
    }
    write_img(&r.work.join("dmg1.img"), &damaged);
    let mut damaged = read_img(&img);
    let root = root_block(&damaged, SYSTEM_AT) as usize;
    damaged[SYSTEM_AT + root * BS + 100] ^= 0x55;
    write_img(&r.work.join("dmg2.img"), &damaged);
    for (name, what) in [("dmg1.img", "superblocks"), ("dmg2.img", "root node")] {
        let mut s = Steps::default();
        let path = s.c("settings path");
        let save = s.c("settings save");
        let gate = s.c("mount d0p1");
        let alive = s.c("echo alive");
        let o = r.boot(booting(r.ide_n(name, "s", 1, false)), s.list);
        r.check(
            &format!("system: a damaged DSystem ({what}) leaves the system read-only and closed, with a message"),
            o[path].contains("cannot be used (damaged DerpFS volume")
                && !o[save].contains("saved to")
                && !o[gate].contains("mounted d0p1")
                && o[alive].contains("alive"),
        );
    }

    // the explorer names it and offers no Eject (a fresh disk: no account, but a settings file)
    let gui_img = r.work.join("sysgui.img");
    let _ = fs::remove_file(&gui_img);
    r.tool_ok("sysdisk", &[s_(&gui_img), s_(&efi), format!("{}=/derpos.conf", s_(&conf))]);
    let (ok, _) = r.gui(
        "system-gui",
        Some(&gui_img),
        &["--boot-disk", "type:gui trace", "wait:2", "expect:d0p2=DSystem (boot, no eject)"],
    );
    r.check("system: the explorer shows DSystem without Eject", ok);

    // 4. hostile DerpFS volumes on other disks: fsck and mount refuse or work, the kernel stays up
    let mut disks = Vec::new();
    let mut steps = Vec::new();
    for (n, seed) in [0x5eed_u64, 0xdead_beef, 0x0123_4567].into_iter().enumerate() {
        let name = format!("hostile{n}.img");
        let path = r.new_disk(&name);
        let data = r.work.join("data.bin");
        write_img(&data, &(0..20000u32).map(|i| (i * 7 % 251) as u8).collect::<Vec<_>>());
        let add = format!("{}=/dir/data.bin", s_(&data));
        r.tool_ok("mkderpfs", &["format".into(), s_(&path), "2".into(), "--set-type".into(), "--add".into(), add]);
        let mut bytes = read_img(&path);
        flip_bytes(&mut bytes, SYSTEM_AT, 40, seed, 24);
        write_img(&path, &bytes);
        disks.extend(r.ide_n(&name, &format!("h{n}"), n, false));
        let id = format!("d{n}p2");
        steps.extend(steps![
            format!("fsck {id}"),
            format!("mount {id}"),
            "ls dir",
            format!("sum dir/data.bin"),
            "umount"
        ]);
    }
    steps.push(Step::from("echo still-alive"));
    let o = r.boot(disks, steps);
    let all = o.0.join("\n");
    r.check(
        "system: corrupted DerpFS volumes are refused or read without bringing the kernel down",
        o[15].contains("still-alive") && !all.contains("panic") && all.contains("d0p2"),
    );
}
