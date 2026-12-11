//! bitlocker (startup keys): cryptsetup's two startup key images (made with Windows 10 and Windows 11, see NOTICE)
//! open with their `.BEK` files from a FAT volume, by `unlock --key` and by typing the file's path at the passphrase
//! prompt (as in the explorer's box). A file of another volume, cut, damaged, oversized or missing files, and a
//! protector that also needs the TPM are refused without a panic.

use super::bitlocker::{answer, disks, protect, unlock_marked, volume};
use super::*;

/// The key files as Windows named them: the GUID of the startup key protector.
const BEK10: &str = "4381F759-C4F8-4DE0-BB61-FC33A831BDA5.BEK";
const BEK11: &str = "AA80A52B-9B66-47AE-B097-33F536FFBB07.BEK";
/// The serials of the NTFS inside (images.conf: 27F7B5DB3754A2A9 and 0C3CBE163CBDFAB2), as DerpOS prints them.
const SERIAL10: &str = "ntfs-a9a25437dbb5f727";
const SERIAL11: &str = "ntfs-b2fabd3c16be3c0c";

/// A FAT32 disk with the key files and broken copies of them.
fn key_disk(r: &R) -> PathBuf {
    let dir = project_root().join("tools").join("fixtures").join("bitlocker");
    let good = fs::read(dir.join(BEK10)).unwrap_or_else(|e| fatal(&format!("{BEK10}: {e}")));
    let mut damaged = good.clone();
    damaged[130] ^= 0x01; // a byte of the external key: AES-CCM refuses the master key
    let files: [(&str, Vec<u8>); 3] =
        [("CUT.BEK", good[..100].to_vec()), ("BAD.BEK", damaged), ("BIG.BEK", vec![0; 5000])];
    let mut args = vec![s_(&r.work.join("bek-keys.img"))];
    for name in [BEK10, BEK11] {
        args.push(format!("{name}={}", dir.join(name).display()));
    }
    for (name, data) in &files {
        let path = r.work.join(format!("bek-{name}"));
        if let Err(e) = fs::write(&path, data) {
            fatal(&format!("cannot write {}: {e}", path.display()));
        }
        args.push(format!("{name}={}", path.display()));
    }
    let _ = fs::remove_file(r.work.join("bek-keys.img"));
    r.tool_ok("mkdisk", &args);
    r.work.join("bek-keys.img")
}

pub(super) fn g_bitlocker_bek(r: &mut R) {
    let windows10 = volume("aes-xts-128-startup-key");
    let mut tpm = windows10.clone();
    protect(&mut tpm, |p| (p == 0x0200).then_some(0x0300)); // TPM and startup key
    let list: Vec<(&str, Vec<u8>)> =
        vec![("sk10", windows10), ("sk11", volume("aes-xts-128-startup-key-win11")), ("sk-tpm", tpm)];
    let mut extra = disks(r, &list);
    let keys = key_disk(r);
    extra.extend(sv![
        "-drive",
        format!("format=raw,file={},if=none,id=keys", base(&keys)),
        "-device",
        "ide-hd,drive=keys,bus=ide.3"
    ]);
    let mut steps = steps![
        "lsblk",
        "mount d3p1",
        format!("unlock d0p1 --key {BEK10}").as_str(),
        "lock d0p1",
        format!("unlock d0p1 --key {BEK11}").as_str(),
        "unlock d0p1 --key CUT.BEK",
        "unlock d0p1 --key BAD.BEK",
        "unlock d0p1 --key BIG.BEK",
        "unlock d0p1 --key NONE.BEK",
        format!("unlock d1p1 --key {BEK11}").as_str(),
        "lock d1p1"
    ];
    steps.extend(unlock_marked("d1p1", BEK11, "typed"));
    steps.extend(steps![format!("unlock d2p1 --key {BEK10}").as_str(), "echo alive"]);
    let o = r.boot(extra, steps);
    r.check(
        "bitlocker: a startup key file (.BEK) opens its volume (unlock --key)",
        o[2].contains("opened with the startup key file") && o[2].contains(&format!("file system serial {SERIAL10}")),
    );
    r.check(
        "bitlocker: a Windows 11 startup key file opens its volume, also typed as a path at the passphrase prompt",
        o[9].contains(&format!("file system serial {SERIAL11}"))
            && answer(&o, 14, "typed").contains(&format!("file system serial {SERIAL11}")),
    );
    r.check(
        "bitlocker: the startup key file of another volume is refused",
        o[4].contains("belongs to another BitLocker volume"),
    );
    r.check(
        "bitlocker: cut, damaged, oversized and missing startup key files are refused; no panic",
        o[5].contains("not a BitLocker startup key file")
            && o[6].contains("does not open the volume")
            && o[7].contains("too large")
            && o[8].contains("cannot be read")
            && o[13].contains("alive")
            && !o.all().any(|t| t.contains("panic")),
    );
    r.check(
        "bitlocker: a protector of TPM and startup key is refused with a message",
        o[12].contains("TPM and startup key"),
    );
}
