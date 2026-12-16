//! USB Attached SCSI: a UAS disk plugged into a running machine, at SuperSpeed (streams) and at high speed (a
//! controller without USB 3 ports). Files are written and copied with several commands in flight, and the device is
//! pulled out under its mounted volume.

use super::fs_fat::{fat_basic_checks, fat_basic_steps};
use super::*;

/// The controller: `uas-hs` has no USB 3 ports, so the device comes up at 480 Mbit/s.
pub fn uas_controller(kind: &str) -> String {
    format!("qemu-xhci,id=x,p3={}", if kind == "uas-hs" { 0 } else { 4 })
}

pub fn g_fs_uas(r: &mut R) {
    // 8 MiB: many commands of 64 KiB, more than are in flight at once
    let big = r.work.join("big.bin");
    let data: Vec<u8> = (0..8u32 << 20).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8).collect();
    let _ = std::fs::write(&big, &data);
    let hash = super::sha::sha_hex(&data);
    for (kind, how) in [("uas", "UAS with streams"), ("uas-hs", "UAS at high speed")] {
        let disk = r.work.join(format!("{kind}.img"));
        let _ = std::fs::remove_file(&disk);
        r.tool_ok("mkdisk", &[s_(&disk), format!("BIG.BIN={}", big.display())]);
        let extra =
            sv!["-device", uas_controller(kind), "-drive", format!("format=raw,file={},if=none,id=d1", base(&disk))];
        // the device is shown to the machine only once its disk is in it
        let mut steps = vec![
            Step::M("device_add usb-uas,id=uas,bus=x.0,attached=false".into()),
            Step::M("device_add scsi-hd,bus=uas.0,scsi-id=0,lun=0,drive=d1".into()),
            Step::M("qom-set uas attached true".into()),
            Step::U(how, 15.0),
            Step::W(1.0),
        ];
        steps.push("lsusb".into());
        steps.extend(fat_basic_steps(0));
        steps.extend(steps![
            "mount d0p1 -w",
            "cp big.bin copy.bin",
            "mount d0p1",
            "sha256 big.bin",
            "sha256 copy.bin",
            "bench disk d0 4",
            "lsusb",
            "mount d0p1 -w",
        ]);
        // pulled out while a batch of reads is in flight
        steps.extend([
            Step::N(b"bench disk d0 64\r".to_vec()),
            Step::W(1.0),
            Step::M("device_del uas".into()),
            Step::U("bench disk: ", 40.0),
            Step::W(3.0),
            "ls".into(),
            "lsblk".into(),
        ]);
        let o = r.boot(extra, steps);
        r.check(&format!("{kind}: a disk plugged in runs on {how}"), o[0].contains(how));
        if !o[0].contains(how) {
            r.say(format!("{kind}: after the plug-in: {:?}", o[0]));
        }
        // the checks of the FAT test count from its first command
        let basic = Outs(o.0[1..14].to_vec());
        fat_basic_checks(r, kind, &basic, &disk);
        r.check(
            &format!("{kind}: an 8 MiB file reads and copies unchanged"),
            o[17].contains(&hash) && o[18].contains(&hash),
        );
        r.check(
            &format!("{kind}: bench disk runs, the device stays"),
            o[19].contains("raw random 4 KiB x16")
                && !o[19].contains("bench disk:")
                && !o[19].contains("failed")
                && o[20].contains("[usb-storage]"),
        );
        r.check(
            &format!("{kind}: pulled out during transfers under its mounted volume, the shell goes on"),
            o[22].contains("bench disk: ") && o[22].contains("removed, unmounted") && o[23].contains("d0  removed"),
        );
    }
}
