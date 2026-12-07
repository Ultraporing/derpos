//! ntp: the time synchronisation against fake servers on the host (10.0.2.2 for the guest). DerpOS reads and writes
//! its settings only on a FAT32 boot partition (the usual vvfat esp is FAT16 and read only), so the group first
//! builds a bootable FAT32 stick with DerpOS itself and then boots twice from it.

use super::*;
use crate::ntpd::{self, Mode};

const GOOD_TIME: u64 = 1_900_000_000; // 2030-03-17 17:46:40 UTC
const OTHER_TIME: u64 = 1_950_000_000; // 2031-10-17 10:40:00 UTC

fn server(mode: Mode, unix: u64) -> String {
    let port = ntpd::start(mode, unix).unwrap_or_else(|| fatal("cannot start the NTP server"));
    format!("10.0.2.2:{port}")
}

pub fn g_ntp(r: &mut R) {
    let good = server(Mode::Good, GOOD_TIME);
    let other = server(Mode::Good, OTHER_TIME);
    let bad: Vec<(String, &str)> = [
        (Mode::BadOriginate, "originate"),
        (Mode::Kiss, "(RATE)"),
        (Mode::Past, "not plausible"),
        (Mode::Future, "not plausible"),
        (Mode::Unsynchronized, "not synchronized"),
        (Mode::Stratum16, "not synchronized"),
        (Mode::Short, "too short"),
    ]
    .iter()
    .map(|&(mode, text)| (server(mode, GOOD_TIME), text))
    .collect();

    let disk = r.work.join("boot.img");
    let _ = fs::remove_file(&disk);
    let efi = r.build.join("esp").join("EFI").join("BOOT").join("BOOTX64.EFI");
    r.tool_ok("mkdisk", &[s_(&disk), format!("K.EFI={}", efi.display())]);
    let made = r.boot(
        r.ide("boot.img", false),
        steps![
            "mount d0p1 -w",
            "mkdir EFI",
            "mkdir EFI/BOOT",
            "cp K.EFI EFI/BOOT/BOOTX64.EFI",
            format!("write derpos.conf # written by the test\\n[DateTime]\\nTimeServers = {good}\\n"),
            "ls EFI/BOOT",
            "umount"
        ],
    );
    if !made[5].contains("BOOTX64.EFI") {
        r.say(format!("making the boot stick failed: {:?}", (0..7).map(|i| made[i].clone()).collect::<Vec<_>>()));
    }
    let from_stick = || {
        let mut args =
            sv!["-drive", "format=raw,file=boot.img,if=none,id=u", "-device", "ide-hd,drive=u,bus=ide.1,bootindex=0"];
        args.extend(netargs());
        args
    };
    let mut p = Plan::default();
    let first =
        p.add(vec![Step::W(8.0), Step::from("ntp"), Step::from("date -u +%F"), Step::from(format!("ntp sync {good}"))]);
    let refused = p.add(bad.iter().map(|(s, _)| Step::from(format!("ntp sync {s}"))).collect());
    let second = p.add(steps![
        "date -u +%F",
        format!("ntp sync {other}"),
        "date -u +%F",
        "ntp",
        "ntp server add x.example",
        "ntp server add bad!name",
        "ntp server add a:0",
        "ntp server set 9 a.example",
        "ntp server add y.example",
        "ntp server add z.example",
        "ntp server add w.example",
        "ntp server del 2",
        "ntp server list",
        "ntp auto off",
        "ntp",
        "settings save",
        "settings path"
    ]);
    let all = r.boot(from_stick(), p.steps);

    let o = all.seg(first);
    let by_itself = o[0].contains(&format!("time server: {good}"))
        && o[0].contains("(clock was set)")
        && o[0].contains("2030-03-17");
    if !by_itself {
        r.say(format!("ntp output: {:?}", o[0]));
    }
    r.check("ntp: synchronises by itself after boot, server and offset shown", by_itself);
    r.check("ntp: the clock has the server's time", o[1].contains("2030-03-17"));
    r.check("ntp: a server is not asked twice within 64 s", o[2].contains("at least 64 s between requests"));
    let o = all.seg(refused);
    let mut all_refused = true;
    for (i, (_, text)) in bad.iter().enumerate() {
        if !(o[i].contains("ntp: ") && o[i].contains(text)) {
            all_refused = false;
            r.say(format!("wanted {text:?}, got {:?}", o[i]));
        }
    }
    r.check("ntp: spoofed, kiss-o'-death, implausible and short answers are refused", all_refused);
    let o = all.seg(second);
    r.check("ntp: refused answers leave the clock alone", o[0].contains("2030-03-17"));
    r.check(
        "ntp sync sets the clock from the server named",
        o[1].contains("the clock was set")
            && o[2].contains("2031-10-17")
            && o[3].contains(&format!("time server: {other}")),
    );
    r.check(
        "ntp server: add, set, del with validation and the limit of four",
        o[5].contains("not a valid server")
            && o[6].contains("not a valid server")
            && o[7].contains("no server number 9")
            && o[10].contains("at most 4")
            && has_all(&o[12], &[&good, "y.example", "z.example"])
            && !o[12].contains("x.example"),
    );
    r.check("ntp auto off is shown", o[14].contains("automatic time: off"));
    let saved = o[15].contains("saved to /derpos.conf on the boot partition") && !o[16].contains("unknown");
    if !saved {
        r.say(format!("save output: {:?} {:?}", o[15], o[16]));
    }
    r.check("settings save writes the boot partition", saved);

    let after =
        r.boot(from_stick(), steps!["settings get TimeServers", "settings get AutoTime", "settings get DateTime"]);
    let kept = after[0].contains("y.example") && after[1].contains("no") && after[2].contains("file");
    if !kept {
        r.say(format!("after reboot: {:?} {:?}", after[0], after[1]));
    }
    r.check("settings survive a reboot (derpos.conf on the boot partition)", kept);
}
