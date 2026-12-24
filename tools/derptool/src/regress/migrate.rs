//! migrate: `install --migrate` (#71). The disks are installs as before #62 (`bootstick ... layout=old`): settings
//! and accounts on the boot partition, an empty partition 2 and unused space behind it. The partition tables are
//! checked from outside (both copies, their checksums, what stayed untouched), also for hostile and torn ones.

use super::system::{booting, read_img, write_img};
use super::*;
use crate::disk::{crc32, gpt_guid_derpfs};

const PW: &str = "hunter22";
const P2: usize = (2048 + 64 * 2048) * 512;
const P2_LEN: usize = 16 * 2048 * 512;

fn le32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap_or([0; 4]))
}

fn le64(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap_or([0; 8]))
}

/// Where the two headers and the two tables of a 96 MiB image are.
fn copies(img: &[u8]) -> [(usize, usize); 2] {
    let last = img.len() / 512 - 1;
    [(512, 1024), (last * 512, (last - 32) * 512)]
}

/// The entries of both copies if both have right checksums and are equal.
fn table(img: &[u8]) -> Option<Vec<u8>> {
    let mut both = copies(img).into_iter().map(|(header, entries)| {
        let mut h = img[header..header + 92].to_vec();
        let own = le32(&h, 16);
        h[16..20].fill(0);
        let e = &img[entries..entries + 128 * 128];
        (&h[..8] == b"EFI PART" && crc32(&h) == own && crc32(e) == le32(&h, 88)).then(|| e.to_vec())
    });
    let (a, b) = (both.next()??, both.next()??);
    (a == b).then_some(a)
}

/// (first, last, name) of entry `number` (1-based).
fn entry(entries: &[u8], number: usize) -> (u64, u64, String) {
    let e = &entries[(number - 1) * 128..number * 128];
    let units: Vec<u16> = e[56..128].chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    (le64(e, 32), le64(e, 40), String::from_utf16_lossy(&units).trim_end_matches('\0').into())
}

/// Adds a DerpFS typed entry in slot `number` to both copies, with right checksums (whatever it covers).
fn add_entry(img: &mut [u8], number: usize, first: u64, last: u64, name: &str) {
    for (header, entries) in copies(img) {
        let e = &mut img[entries + (number - 1) * 128..entries + number * 128];
        e.fill(0);
        e[..16].copy_from_slice(&gpt_guid_derpfs());
        e[16] = number as u8;
        e[32..40].copy_from_slice(&first.to_le_bytes());
        e[40..48].copy_from_slice(&last.to_le_bytes());
        for (i, unit) in name.encode_utf16().enumerate() {
            e[56 + i * 2..58 + i * 2].copy_from_slice(&unit.to_le_bytes());
        }
        let crc = crc32(&img[entries..entries + 128 * 128]);
        img[header + 88..header + 92].copy_from_slice(&crc.to_le_bytes());
        img[header + 16..header + 20].fill(0);
        let own = crc32(&img[header..header + 92]);
        img[header + 16..header + 20].copy_from_slice(&own.to_le_bytes());
    }
}

/// The first sector behind partition 2, where the unused space starts.
const GAP: u64 = ((P2 + P2_LEN) / 512) as u64;

pub fn g_migrate(r: &mut R) {
    let efi = r.build.join("esp").join("EFI").join("BOOT").join("BOOTX64.EFI");
    let drivers = r.work.join("drv");
    let _ = fs::create_dir_all(&drivers);
    write_img(&drivers.join("MANIFEST.TXT"), b"serial 1\n");
    let old = r.work.join("old.img");
    let _ = fs::remove_file(&old);
    r.tool_ok("bootstick", &[s_(&old), s_(&efi), "layout=old".into(), format!("drivers={}", s_(&drivers))]);
    let pristine = read_img(&old);

    // 1. settings and an account on the ESP, then the move into the unused space; partition 2 holds foreign data
    let mut img = pristine.clone();
    img[P2 + 100..P2 + 108].copy_from_slice(b"precious");
    write_img(&r.work.join("mig.img"), &img);
    let before = img[P2..P2 + P2_LEN].to_vec();
    let disk = booting(r.ide_n("mig.img", "m", 1, false));
    let mut s = Steps::default();
    s.c("settings set clock.seconds yes");
    s.c("settings save");
    s.typed("user add alice", &[(NEW, PW), (AGAIN, PW)]);
    s.login("alice", PW);
    s.c("mount d0p1 -w");
    s.c("write GUI.DS echo hi");
    s.c("umount");
    let foreign = s.c("install --migrate d0p2 --yes");
    let esp = s.c("install --migrate d0p1 --yes");
    let plan = s.c("install --migrate");
    let unchanged = s.c("lsblk");
    let apply = s.c("install --migrate --yes");
    let path = s.c("settings path");
    let again = s.c("install --migrate --yes");
    s.c("mount d0p1");
    let esp_ls = s.c("ls");
    s.c("umount");
    let fsck = s.c("fsck d0p3");
    // as if the first run had stopped before the removal
    s.c("mount d0p1 -w");
    s.c("write derpos.users stale");
    s.c("umount");
    let left = s.c("install --migrate");
    let finish = s.c("install --migrate --yes");
    s.c("mount d0p1");
    let after_ls = s.c("ls");
    s.c("umount");
    let o = r.boot(disk.clone(), s.list);
    r.check(
        "migrate: a partition with data and the boot partition are refused",
        o[foreign].contains("not empty") && o[esp].contains("only another partition"),
    );
    r.check(
        "migrate: without --yes only the plan is shown and nothing changes",
        o[plan].contains("nothing was changed") && o[plan].contains("d0p3") && !o[unchanged].contains("d0p3"),
    );
    r.check(
        "migrate: --yes makes DSystem in the unused space and it is in use at once",
        o[apply].contains("install: done")
            && o[path].contains("system volume DSystem (d0p3)")
            && o[again].contains("already")
            && o[fsck].contains("DerpFS clean, label \"DSystem\""),
    );
    r.check(
        "migrate: settings and accounts leave the boot partition, the other files stay",
        !o[esp_ls].contains("derpos.conf") && !o[esp_ls].contains("derpos.users") && o[esp_ls].contains("HELLO.TXT"),
    );
    let img = read_img(&r.work.join("mig.img"));
    let good = table(&img).is_some_and(|t| entry(&t, 3).0 == GAP && entry(&t, 3).2 == "DSystem");
    let (code, listed, _) = r.tool("mkderpfs", &["ls".into(), s_(&r.work.join("mig.img")), "3".into()]);
    r.check(
        "migrate: both GPT copies are valid, DSystem has the files, partition 2 is untouched",
        good && img[P2..P2 + P2_LEN] == before[..]
            && code == 0
            && ["derpos.conf", "derpos.users", "manifest.txt", "HELLO.TXT"].iter().all(|f| listed.contains(f)),
    );
    r.check(
        "migrate: the start script gui.ds moves along, a rerun removes originals left on the boot partition",
        listed.contains("gui.ds")
            && o[left].contains("would be removed")
            && o[finish].contains("gone from the boot partition")
            && !o[after_ls].contains("derpos.users"),
    );
    let mut s = Steps::default();
    let seconds = s.c("settings get clock.seconds");
    let login = s.login("alice", PW);
    let o = r.boot(disk, s.list);
    r.check(
        "migrate: the next start reads settings and accounts from DSystem",
        o[seconds].contains("yes") && o[login].contains("alice"),
    );

    // 2. a damaged primary table, the empty partition 2 is taken and grows over the unused space
    let mut img = pristine.clone();
    img[1024 + 300] ^= 0x55;
    write_img(&r.work.join("torn.img"), &img);
    let mut s = Steps::default();
    let plan = s.c("install --migrate d0p2");
    let apply = s.c("install --migrate d0p2 --yes");
    let o = r.boot(booting(r.ide_n("torn.img", "t", 1, false)), s.list);
    let img = read_img(&r.work.join("torn.img"));
    let grown = table(&img)
        .is_some_and(|t| entry(&t, 2).2 == "DSystem" && entry(&t, 2).1 > GAP && entry(&t, 3) == (0, 0, String::new()));
    r.check(
        "migrate: an empty partition becomes DSystem and grows, a damaged table copy is rewritten",
        o[plan].contains("is FORMATTED") && o[apply].contains("install: done") && grown,
    );

    // 3. an interrupted migration: its partition is picked up again
    let mut img = pristine.clone();
    add_entry(&mut img, 3, GAP, GAP + 12 * 2048 - 1, "DerpOS new");
    img[GAP as usize * 512 + 4096] = 7;
    write_img(&r.work.join("resume.img"), &img);
    let mut s = Steps::default();
    let apply = s.c("install --migrate --yes");
    let o = r.boot(booting(r.ide_n("resume.img", "r", 1, false)), s.list);
    let img = read_img(&r.work.join("resume.img"));
    r.check(
        "migrate: an interrupted run is taken up again",
        o[apply].contains("install: done") && table(&img).is_some_and(|t| entry(&t, 3).2 == "DSystem"),
    );

    // 4. hostile tables are not changed: overlapping partitions, a hybrid MBR
    let mut overlap = pristine.clone();
    add_entry(&mut overlap, 3, GAP - 100, GAP + 8 * 2048, "x");
    let mut hybrid = pristine.clone();
    hybrid[462 + 4] = 0x83;
    hybrid[462 + 8] = 1;
    hybrid[462 + 12] = 1;
    // checksums right, but a header of 96 bytes: not damaged, so not to be replaced by the backup
    let mut unusual = pristine.clone();
    unusual[512 + 12] = 96;
    unusual[512 + 16..512 + 20].fill(0);
    let own = crc32(&unusual[512..512 + 96]);
    unusual[512 + 16..512 + 20].copy_from_slice(&own.to_le_bytes());
    let mut refused = true;
    for (name, img, why) in [
        ("overlap.img", overlap, "overlap"),
        ("hybrid.img", hybrid, "no plain GPT"),
        ("odd.img", unusual, "unexpected partition"),
    ] {
        write_img(&r.work.join(name), &img);
        let mut s = Steps::default();
        let apply = s.c("install --migrate --yes");
        let o = r.boot(booting(r.ide_n(name, "h", 1, false)), s.list);
        let after = read_img(&r.work.join(name));
        refused &= o[apply].contains(why) && after[..34 * 512] == img[..34 * 512] && after[P2..] == img[P2..];
    }
    r.check(
        "migrate: overlapping partitions, a hybrid MBR and an unusual GPT are refused, nothing is written",
        refused,
    );

    // 5. the kernel reads the backup of a disk whose primary table is torn (plugged in, so no firmware repairs it)
    let mut img = pristine;
    img[1024 + 40] ^= 0x55;
    write_img(&r.work.join("plug.img"), &img);
    let mut extra = sv!["-device", "qemu-xhci,id=x", "-drive"];
    extra.push("format=raw,file=plug.img,if=none,id=p,read-only=on".into());
    let steps = vec![Step::M("device_add usb-storage,bus=x.0,drive=p,id=plug".into()), Step::W(4.0), "lsblk".into()];
    let o = r.boot(extra, steps);
    r.check(
        "migrate: a disk with a torn primary table is read from the backup",
        o[0].contains("d0p1") && o[0].contains("d0p2"),
    );
}
