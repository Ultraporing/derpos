//! Removable media: a disc that is changed or taken out under a mounted volume (USB CD-ROM drive), and `eject`.

use super::*;

pub fn g_media(r: &mut R) {
    let _ = fs::write(r.work.join("media1.img"), iso_image(b"Disc ONE\n"));
    let _ = fs::write(r.work.join("media2.img"), iso_image(b"Disc TWO\n"));
    let o = r.boot(
        r.usb_cd(&r.work.join("media1.img").to_string_lossy()),
        vec![
            Step::from("lsblk"),
            "mount d0p1".into(),
            "cat HELLO.TXT".into(),
            // another disc in the same drive (UNIT ATTENTION: medium may have changed), found by the polling
            Step::M("change c1 media2.img raw".into()),
            Step::W(3.0),
            "cat HELLO.TXT".into(),
            "lsblk".into(),
            "mount d0p1".into(),
            "cat HELLO.TXT".into(),
            "eject d0".into(),
            "lsblk".into(),
            Step::M("change c1 media1.img raw".into()),
            Step::W(3.0),
            "lsblk".into(),
            "mount d0p1".into(),
            "cat HELLO.TXT".into(),
            // taken out by hand under the mounted volume (MEDIUM NOT PRESENT)
            Step::M("eject -f c1".into()),
            Step::W(3.0),
            "cat HELLO.TXT".into(),
            "lsblk".into(),
            "eject d9".into(),
            "uptime".into(),
        ],
    );
    r.check("media: the first disc mounts and its file reads", o[2].contains("Disc ONE"));
    r.check(
        "media: a changed disc unmounts the old volume with a message, nothing of the old disc is read again",
        o[3].contains("medium was changed or removed") && !o[3].contains("Disc ONE"),
    );
    r.check(
        "media: the new disc mounts and shows its own file (no stale cache)",
        o[5].contains("ISO 9660") && o[6].contains("Disc TWO") && !o[6].contains("Disc ONE"),
    );
    r.check(
        "media: eject unmounts, opens the tray and lsblk shows no medium",
        o[7].contains("ejected") && o[8].contains("no medium") && !o[8].contains("d0p1"),
    );
    r.check(
        "media: a disc put in after an eject is found and mounts",
        o[9].contains("ISO 9660") && o[10].contains("mounted d0p1") && o[11].contains("Disc ONE"),
    );
    r.check(
        "media: a disc taken out under a mounted volume gives a clear message and lsblk shows no medium",
        o[12].contains("medium was changed or removed") && o[13].contains("no medium"),
    );
    r.check("media: eject of an unknown drive is refused and the shell goes on", o[14].contains("no such drive"));
}
