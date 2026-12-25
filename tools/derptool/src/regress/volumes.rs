//! volumes: names of volumes (alias, label, DBoot), the `alias` command and its place in derpos.conf (#64), and
//! the boot volume: no eject, boot files only with -f (#61). The disks are mkdisk images with a patched FAT label
//! and GPT partition name, so that hostile names can be tried.

use super::*;

/// The disk the system starts from, without a label: it is called DBoot.
const NO_LABEL: &[u8; 11] = b"NO NAME    ";
/// A label with an escape sequence and a bell.
const BAD_LABEL: &[u8; 11] = b"BAD\x1b[2JX\x07  ";
/// A GPT name that turns its end around (U+202E) and rings.
const BAD_PART_NAME: &str = "Evil\u{202E}txt.exe\u{7}";

fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 { crc >> 1 ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

/// Changes the FAT label of partition 1 and the GPT name of partition 2 of a mkdisk image (both GPT copies, CRCs
/// made right again).
pub fn patch_names(path: &Path, label: Option<&[u8; 11]>, second_name: Option<&str>) {
    let mut img = fs::read(path).unwrap_or_else(|e| fatal(&format!("cannot read {}: {e}", path.display())));
    let sectors = img.len() / 512;
    if let Some(label) = label {
        let first = u64::from_le_bytes(img[1024 + 32..1024 + 40].try_into().unwrap_or([0; 8])) as usize;
        for boot in [first, first + 6] {
            img[boot * 512 + 71..boot * 512 + 82].copy_from_slice(label);
        }
    }
    if let Some(name) = second_name {
        let units: Vec<u16> = name.encode_utf16().take(36).collect();
        for table in [2, sectors - 33] {
            let entry = table * 512 + 128 + 56;
            img[entry..entry + 72].fill(0);
            for (i, u) in units.iter().enumerate() {
                img[entry + 2 * i..entry + 2 * i + 2].copy_from_slice(&u.to_le_bytes());
            }
        }
        let entries = crc32(&img[1024..1024 + 128 * 128]);
        for header in [1, sectors - 1] {
            let h = header * 512;
            img[h + 88..h + 92].copy_from_slice(&entries.to_le_bytes());
            img[h + 16..h + 20].fill(0);
            let size = u32::from_le_bytes(img[h + 12..h + 16].try_into().unwrap_or([92, 0, 0, 0])) as usize;
            let own = crc32(&img[h..h + size.min(512)]);
            img[h + 16..h + 20].copy_from_slice(&own.to_le_bytes());
        }
    }
    fs::write(path, img).unwrap_or_else(|e| fatal(&format!("cannot write {}: {e}", path.display())));
}

pub fn g_volumes(r: &mut R) {
    let stick = r.boot_stick("vboot.img", "# volumes test");
    patch_names(&stick, Some(NO_LABEL), None);
    let other = r.new_disk("vother.img");
    patch_names(&other, Some(BAD_LABEL), Some(BAD_PART_NAME));
    let mut disks = r.ide_n("vother.img", "d0", 1, false);
    disks.extend(r.ide_n("vboot.img", "d1", 2, false));
    let last = disks.len() - 1;
    disks[last] += ",bootindex=0";
    let o = r.boot(
        disks.clone(),
        steps![
            "lsblk",
            "alias d0p1 Games",
            "alias d1p1 games",
            "alias d0p2 bad/name",
            "alias d0p2 d1p1",
            "alias",
            "mount Games",
            "umount",
            "alias d0p2 Spare",
            "settings save",
            "alias -d Spare",
            "settings save",
            "mount DBoot -w",
            "rm EFI/BOOT/BOOTX64.EFI",
            "write EFI/BOOT/BOOTX64.EFI x",
            "mv EFI/BOOT/BOOTX64.EFI k.efi",
            "rm -r EFI",
            "rm derpos.conf",
            "write note.txt hi",
            "cp -f note.txt EFI/BOOT/T.EFI",
            "rm -f EFI/BOOT/T.EFI",
            "ls EFI/BOOT",
            "cat note.txt",
            "eject d1",
            "rm \"EFI/BOOT/BOOTX64.EFI.\"",
            "ls EFI/BOOT",
            "umount",
            "selftest"
        ],
    );
    let lsblk = &o[0];
    r.check(
        "volumes: lsblk shows DBoot for the boot partition and the label of the others",
        lsblk.contains("d1p1") && lsblk.contains("DBoot") && lsblk.contains("started from here"),
    );
    r.check(
        "volumes: a hostile label and partition name are shown without control and direction characters",
        lsblk.contains("BAD[2JX")
            && lsblk.contains("Eviltxt.exe")
            && !lsblk.contains('\u{1b}')
            && !lsblk.contains('\u{7}')
            && !lsblk.contains('\u{202E}'),
    );
    r.check(
        "alias: set, listed, mount by alias",
        o[1].contains("d0p1 is now called Games")
            && o[5].contains("Games  d0p1")
            && o[6].contains("mounted d0p1 (FAT32) read-only, named Games"),
    );
    r.check(
        "alias: a name taken by another volume, a bad character and an id are refused",
        o[2].contains("another volume has this alias")
            && o[3].contains("an alias may use letters")
            && o[4].contains("cannot look like a volume id"),
    );
    r.check("alias: removed with -d", o[10].contains("Spare removed") && o[11].contains("saved"));
    r.check(
        "boot volume: kernel and boot files are refused without -f",
        o[12].contains("mounted d1p1 (FAT32) read-write, named DBoot")
            && (13..=17).all(|n| o[n].contains("a boot file of the volume the system started from"))
            && o[21].contains("BOOTX64.EFI")
            && !o[21].contains("T.EFI"),
    );
    r.check(
        "boot volume: other files are written as on any volume, -f lets a boot file through",
        o[22].contains("hi") && !o[19].contains("error") && !o[20].contains("error"),
    );
    r.check("boot volume: the drive the system started from is not ejected", o[23].contains("cannot be ejected"));
    r.check(
        "boot volume: a trailing dot does not get past the guard",
        o[24].contains("a boot file of the volume") && o[25].contains("BOOTX64.EFI"),
    );
    r.check(
        "selftest: volume names, hostile labels, boot file guard",
        o[27].contains("selftest:") && !o[27].contains("FAILED"),
    );

    // after a restart the alias comes from derpos.conf; the removed one stays removed
    let p = r.boot(disks, steps!["alias", "lsblk", "mount games", "umount", b"mount Ga\t"]);
    r.check(
        "alias: kept in derpos.conf across a restart, a removed one stays removed",
        p[0].contains("Games  d0p1") && !p[0].contains("Spare") && p[1].contains("Games (alias of BAD[2JX)"),
    );
    r.check("alias: names match without case", p[2].contains("mounted d0p1"));
    r.check("alias: Tab completes an alias after mount", p[4].contains("mounted d0p1 (FAT32) read-only, named Games"));
}

pub fn g_gui_volumes(r: &mut R) {
    // the boot stick alone: d0p1 is DBoot (no eject), d0p2 has no file system
    let stick = r.boot_stick("gvol.img", "# volumes desktop test");
    patch_names(&stick, Some(NO_LABEL), None);
    let (ok, out) = r.gui(
        "gui-volumes",
        Some(&stick),
        &[
            "--boot-disk",
            "type:gui trace",
            "wait:2",
            "expect:gui: places d0p1=DBoot (boot, no eject)",
            "move:740,150",
            "rclick",
            "expect:gui: place menu d0p1: Set alias..., Properties",
            "move:760,162", // Set alias...
            "click",
            "expect:gui: alias d0p1: asked",
            "type:Docs",
            "expect:gui: explorer alias d0p1 = Docs",
            "expect:gui: places d0p1=Docs (boot, no eject)",
            "move:740,150",
            "rclick",
            "move:760,182", // Properties
            "click",
            "expect:gui: message Properties of Docs: Name: Docs  Alias: Docs  Label: none  Id: d0p1",
            "key:ret",
            "move:740,186", // d0p2: no file system, but a GPT GUID
            "rclick",
            "move:760,196",
            "click",
            "expect:gui: alias d0p2: asked",
            "type:Archive",
            "expect:gui: explorer alias d0p2 = Archive",
            "move:740,150",
            "click",
            "expect:gui: explorer mounted d0p1 FAT32 ro",
            "move:815,147", // where Eject is on other volumes
            "click",
            "wait:1",
            "move:600,600",
            "shot:explorer-volumes",
            "move:926,129", // Unmount in the toolbar lets the volume go, unlike Eject
            "click",
            "expect:gui: explorer unmount button",
            "expect:gui: explorer unmounted",
            "key:ctrl-alt-q",
            "wait:1",
            "cmd:alias",
            "expect:Docs  d0p1",
        ],
    );
    // the driver works on a copy of the stick: derpos.conf on it holds the alias
    let disk = fs::read(r.work.join("gui-volumes").join("disk.img")).unwrap_or_default();
    let saved = disk.windows(9).any(|w| w == b"[Volumes]") && disk.windows(7).any(|w| w == b" = Docs");
    r.check("desktop explorer: Set alias... and Properties in the places menu, saved at once", ok && saved);
    r.check(
        "desktop explorer: the volume the system started from has no Eject",
        ok && out.find("explorer unmounted") > out.find("explorer unmount button")
            && out.matches("explorer unmounted").count() == 1,
    );
}
