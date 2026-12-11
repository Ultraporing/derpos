//! bitlocker: volumes encrypted by Windows itself (not by DerpOS's own code) are unlocked with the password and the
//! recovery password; the serial number of the file system inside (from the decrypted boot sector) must be the one
//! Windows gave it. Then damaged and hostile copies, refused protectors, and writing through the decrypted view.
//!
//! tools/fixtures/bitlocker/*.sparse are cryptsetup's test images (tests/bitlk-images.tar.xz of
//! https://gitlab.com/cryptsetup/cryptsetup, GPL-2.0-or-later, made with Windows 10 by the cryptsetup authors; see
//! NOTICE), stored as their non-zero sectors (`derptool sparse`): the boot sectors and the metadata, the file
//! systems' contents were not kept. Passwords, recovery passwords and serials are from the images.conf there.
//!
//! `*-linux-fat.sparse` are two of them (aes-xts-128, aes-cbc-elephant-256) with a small FAT12 written through Linux
//! dm-crypt, so that the data sectors are checked against another implementation too. Made once in the Alpine VM
//! (`derptool linuxvm --disk <image with MBR> --pkg cryptsetup,dosfstools,mtools`, cryptsetup 2.8.8):
//!
//!     echo -n anaconda | cryptsetup bitlkOpen /dev/sda1 bl --key-file -
//!     mkfs.vfat -n LINUXFAT /dev/mapper/bl 4096          (4 MiB, below every metadata area and the moved boot sectors)
//!     echo "Hello from Linux in BitLocker" > /tmp/l.txt && mcopy -i /dev/mapper/bl /tmp/l.txt ::linux.txt
//!     cryptsetup close bl
//!
//! then the partition cut out of the image (`dd bs=1M skip=1`) and `derptool sparse`.

use super::luks2::{disk, fixture};
use super::*;

const PASS: &str = "anaconda";

/// (fixture, recovery password, serial as DerpOS prints it)
const XTS128: (&str, &str, &str) =
    ("aes-xts-128", "235818-357951-253979-013365-241120-245575-342914-591910", "ntfs-b4414e84714e8468");
const XTS256: (&str, &str, &str) =
    ("aes-xts-256", "404558-436711-420860-678557-638220-018909-039941-695321", "ntfs-ce02077e30077edc");
const CBC128: (&str, &str, &str) =
    ("aes-cbc-128", "042647-302313-590458-071500-554323-116567-412181-516978", "ntfs-131ef1d456f1d4f2");
const ELEPHANT256: (&str, &str, &str) =
    ("aes-cbc-elephant-256", "618871-562507-462814-555324-264660-562727-105171-668195", "ntfs-7106d2b444d2b436");
const XTS4K: (&str, &str, &str) =
    ("aes-xts-128-4k", "486552-140030-675719-163900-264671-413787-580239-152614", "ntfs-0cace8c2d4e8c264");
const TOGO: (&str, &str, &str) =
    ("togo-aes-xts-128", "243067-548680-059818-148852-287771-550088-628265-631653", "fat-162dc4fe");
const SMART_CARD_RECOVERY: &str = "538329-080597-399190-348700-323345-161062-279807-230978";
const TEXT: &str = "Written into BitLocker by DerpOS";
const LINUX_TEXT: &str = "Hello from Linux in BitLocker";

pub(super) fn volume(name: &str) -> Vec<u8> {
    let packed = fixture(&format!("bitlocker/{name}.sparse"));
    crate::sparse::expand(&packed).unwrap_or_else(|e| fatal(&format!("bitlocker fixture {name}: {e}")))
}

fn le16(v: &[u8], at: usize) -> usize {
    u16::from_le_bytes([v[at], v[at + 1]]) as usize
}

/// The byte offsets of the three metadata copies (header block at 160 of the first sector).
fn copies(v: &[u8]) -> [usize; 3] {
    core::array::from_fn(|i| u64::from_le_bytes(v[176 + 8 * i..184 + 8 * i].try_into().unwrap()) as usize)
}

/// Writes the CRC32 of copy `at` into its validation block again.
fn recrc(v: &mut [u8], at: usize) {
    let size = le16(v, at + 8) << 4;
    let crc = crc32(&v[at..at + size]);
    v[at + size + 4..at + size + 8].copy_from_slice(&crc.to_le_bytes());
}

/// CRC-32 (IEEE), as the FVE metadata validation block stores it.
fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & 0u32.wrapping_sub(crc & 1));
        }
    }
    !crc
}

/// Every key protector of every copy is made a TPM protector (with valid CRCs).
fn tpm_only(v: &mut [u8]) {
    protect(v, |_| Some(0x0100));
}

/// Sets the protection of the key protectors that `change` gives one for, in every copy (with valid CRCs).
pub(super) fn protect(v: &mut [u8], change: impl Fn(u16) -> Option<u16>) {
    for at in copies(v) {
        let meta_size = u32::from_le_bytes(v[at + 64..at + 68].try_into().unwrap()) as usize;
        let mut e = at + 112;
        while e + 8 <= at + 64 + meta_size {
            let size = le16(v, e);
            if size < 8 {
                break;
            }
            if le16(v, e + 2) == 2 {
                if let Some(p) = change(le16(v, e + 8 + 26) as u16) {
                    v[e + 8 + 26..e + 8 + 28].copy_from_slice(&p.to_le_bytes());
                }
            }
            e += size;
        }
        recrc(v, at);
    }
}

/// Steps: unlock `volume` with `password`, then a marker command whose output holds the answer.
pub(super) fn unlock_marked(volume: &str, password: &str, marker: &str) -> Vec<Step> {
    let mut steps = super::luks2::unlock(volume, password);
    steps.extend(steps![format!("echo =={marker}==").as_str()]);
    steps
}

pub(super) fn disks(r: &R, list: &[(&str, Vec<u8>)]) -> Vec<String> {
    let mut extra = Vec::new();
    for (n, (name, data)) in list.iter().enumerate() {
        let d = disk(r, &format!("bitlocker-{name}"), data);
        extra.extend(sv!["-drive", format!("format=raw,file={},if=none,id=b{n}", base(&d)), "-device"]);
        extra.push(if n < 6 {
            format!("ide-hd,drive=b{n},bus=ide.{n}")
        } else {
            format!("nvme,drive=b{n},serial=b{n}")
        });
    }
    extra
}

/// The output of the step that echoed `marker`.
pub(super) fn answer(o: &Outs, count: usize, marker: &str) -> String {
    (0..count).map(|i| o[i].clone()).find(|t| t.contains(&format!("=={marker}=="))).unwrap_or_default()
}

pub fn g_bitlocker(r: &mut R) {
    // first boot: every cipher, both kinds of password, 4 KiB sectors, To Go, a suspended volume
    let read: Vec<(&str, Vec<u8>)> = [XTS128, XTS256, CBC128, ELEPHANT256, XTS4K, TOGO]
        .iter()
        .map(|c| (c.0, volume(c.0)))
        .chain([("clearkey", volume("aes-xts-128-clearkey-only"))])
        .collect();
    let mut steps = steps!["lsblk"];
    steps.extend(unlock_marked("d0p1", "wrong-pass", "wrong"));
    steps.extend(unlock_marked("d0p1", PASS, "xts128-pw"));
    steps.extend(steps!["lock"]);
    steps.extend(unlock_marked("d0p1", XTS128.1, "xts128-rp"));
    steps.extend(unlock_marked("d1p1", XTS256.1, "xts256"));
    steps.extend(unlock_marked("d2p1", PASS, "cbc128"));
    steps.extend(unlock_marked("d3p1", ELEPHANT256.1, "elephant256"));
    steps.extend(unlock_marked("d4p1", PASS, "xts4k"));
    steps.extend(unlock_marked("d5p1", PASS, "togo"));
    steps.extend(unlock_marked("d6p1", "anything", "clearkey"));
    steps.extend(steps!["lsblk", "lock", "lsblk"]);
    let o = r.boot(disks(r, &read), steps);
    let n = 14;
    let opened = |marker: &str, how: &str, serial: &str| {
        let a = answer(&o, n, marker);
        a.contains(how) && a.contains(&format!("file system serial {serial}"))
    };
    r.check("bitlocker: volumes made by Windows are named as BitLocker", o[0].matches("BitLocker").count() >= 7);
    r.check("bitlocker: a wrong password is refused", answer(&o, n, "wrong").contains("wrong passphrase"));
    r.check(
        "bitlocker: AES-XTS 128 opens with the password and with the recovery password",
        opened("xts128-pw", "AES-XTS 128, opened with the password", XTS128.2)
            && opened("xts128-rp", "opened with the recovery password", XTS128.2),
    );
    r.check("bitlocker: AES-XTS 256 opens (recovery password)", opened("xts256", "AES-XTS 256", XTS256.2));
    r.check(
        "bitlocker: AES-CBC and AES-CBC with the Elephant diffuser open",
        opened("cbc128", "AES-CBC 128, opened with the password", CBC128.2)
            && opened("elephant256", "AES-CBC 256 with Elephant diffuser", ELEPHANT256.2),
    );
    r.check(
        "bitlocker: 4 KiB sectors and BitLocker To Go (FAT) open",
        opened("xts4k", "AES-XTS 128", XTS4K.2) && opened("togo", "BitLocker To Go", TOGO.2),
    );
    r.check(
        "bitlocker: a suspended volume opens with its clear key",
        opened("clearkey", "clear key", "ntfs-3aa1e506dde506f4"),
    );
    r.check(
        "bitlocker: lsblk shows the unlocked views, lock forgets them",
        o[n - 3].matches("unlocked BitLocker").count() == 7 && !o[n - 1].contains("unlocked BitLocker"),
    );

    // second boot: damaged, hostile and refused volumes
    let base_volume = volume(XTS128.0);
    let at = copies(&base_volume);
    let mut first_bad = base_volume.clone();
    first_bad[at[0] + 200] ^= 0x55;
    let mut all_bad = first_bad.clone();
    all_bad[at[1] + 200] ^= 0x55;
    all_bad[at[2] + 200] ^= 0x55;
    let mut tampered = base_volume.clone();
    for &c in &at {
        tampered[c + 104] ^= 0x01; // the creation time, with valid CRCs: only the validation hash notices
        recrc(&mut tampered, c);
    }
    let mut tpm = base_volume.clone();
    tpm_only(&mut tpm);
    let mut vista = base_volume.clone();
    vista[..3].copy_from_slice(&[0xEB, 0x52, 0x90]);
    let mut converting = base_volume.clone();
    for &c in &at {
        converting[c + 12] = 2; // current state: not "fully encrypted" (4)
        recrc(&mut converting, c);
    }
    let hostile: Vec<(&str, Vec<u8>)> = vec![
        ("first-bad", first_bad),
        ("all-bad", all_bad),
        ("tampered", tampered),
        ("tpm", tpm),
        ("smartcard", volume("aes-xts-128-smart-card")),
        ("eow", volume("aes-xts-128-eow")),
        ("vista", vista),
        ("converting", converting),
    ];
    let mut steps = steps!["lsblk"];
    steps.extend(unlock_marked("d0p1", PASS, "first-bad"));
    steps.extend(unlock_marked("d1p1", PASS, "all-bad"));
    steps.extend(unlock_marked("d2p1", PASS, "tampered"));
    steps.extend(unlock_marked("d3p1", PASS, "tpm"));
    steps.extend(unlock_marked("d4p1", PASS, "smartcard-pw"));
    steps.extend(unlock_marked("d4p1", SMART_CARD_RECOVERY, "smartcard-rp"));
    steps.extend(unlock_marked("d5p1", PASS, "eow"));
    steps.extend(unlock_marked("d6p1", PASS, "vista"));
    steps.extend(unlock_marked("d7p1", PASS, "converting"));
    steps.extend(steps!["echo alive"]);
    let o = r.boot(disks(r, &hostile), steps);
    let n = 11;
    let said = |marker: &str, text: &str| answer(&o, n, marker).contains(text);
    r.check(
        "bitlocker: a damaged first metadata copy falls back to the second",
        said("first-bad", "metadata copy 2 of 3 used") && said("first-bad", XTS128.2),
    );
    r.check(
        "bitlocker: all three metadata copies damaged is refused",
        said("all-bad", "all three metadata copies are damaged"),
    );
    r.check(
        "bitlocker: metadata changed with valid CRCs is refused by the validation hash",
        said("tampered", "the metadata was changed"),
    );
    r.check(
        "bitlocker: TPM-only volumes are refused with a message (the recovery password is the way)",
        said("tpm", "TPM only: type the recovery password"),
    );
    r.check(
        "bitlocker: smart card protector refused, its recovery password opens the volume",
        said("smartcard-pw", "Smart card: type the recovery password")
            && said("smartcard-rp", "opened with the recovery password"),
    );
    r.check(
        "bitlocker: a volume that is not fully encrypted is refused; no panic",
        said("eow", "not fully encrypted") && o[n - 1].contains("alive") && !o.all().any(|t| t.contains("panic")),
    );
    r.check(
        "bitlocker: Windows Vista volumes and volumes being converted are refused",
        said("vista", "Windows Vista") && said("converting", "being encrypted or decrypted"),
    );
    g_bitlocker_write(r);
    super::bitlocker_bek::g_bitlocker_bek(r);
}

/// Third boot: the FAT that Linux wrote through dm-crypt (XTS and Elephant) is read, written, locked, unlocked with
/// the recovery password and read again.
fn g_bitlocker_write(r: &mut R) {
    // d0, d1: the FAT12 that Linux wrote (DerpOS reads FAT12 only); d2, d3: DerpFS made and written by DerpOS
    let list: Vec<(&str, Vec<u8>)> = vec![
        ("linux-xts", volume("aes-xts-128-linux-fat")),
        ("linux-elephant", volume("aes-cbc-elephant-256-linux-fat")),
        ("w-xts", volume(XTS128.0)),
        ("w-elephant", volume(ELEPHANT256.0)),
    ];
    let mut steps = Vec::new();
    for (n, recovery) in [XTS128.1, ELEPHANT256.1].iter().enumerate() {
        steps.extend(unlock_marked(&format!("d{n}p1"), recovery, &format!("linux{n}")));
        steps.extend(steps![format!("mount d{n}p1").as_str(), "cat linux.txt", "lock"]);
    }
    let (text1, text2) = (format!("{TEXT} with XTS"), format!("{TEXT} with Elephant"));
    for (n, (text, recovery)) in [(&text1, XTS128.1), (&text2, ELEPHANT256.1)].iter().enumerate() {
        let v = format!("d{}p1", n + 2);
        steps.extend(unlock_marked(&v, PASS, &format!("w{n}")));
        steps.extend(steps![format!("mkfs {v} --force").as_str(), format!("mount {v} -w").as_str()]);
        steps.extend(steps![format!("write secret.txt {text}").as_str(), "umount", "lock"]);
        steps.extend(unlock_marked(&v, recovery, &format!("w{n}-again")));
        steps.extend(steps![format!("mount {v}").as_str(), "cat secret.txt", "umount", "lock"]);
    }
    let o = r.boot(disks(r, &list), steps);
    // command steps: per Linux volume 4 (2: cat), then per DerpFS volume 11 (2: mount -w, 8: cat)
    let linux = |base: usize| o[base + 1].contains("(FAT12)") && o[base + 2].contains(LINUX_TEXT);
    let derpfs = |base: usize, text: &str| o[base + 2].contains("read-write") && o[base + 8].contains(text);
    let mut kept = true;
    for (name, before) in &list[2..] {
        let after = fs::read(r.work.join(format!("bitlocker-{name}.img"))).unwrap_or_default();
        let start = 2048 * 512;
        kept &= after.len() == start + before.len()
            && copies(before).iter().all(|&c| after[start + c..start + c + 65536] == before[c..c + 65536])
            && after[start..start + 512] == before[..512]
            && !after.windows(TEXT.len()).any(|w| w == TEXT.as_bytes());
    }
    r.check("bitlocker: a FAT written by Linux dm-crypt inside BitLocker mounts and reads (XTS)", linux(0));
    r.check("bitlocker: the same with AES-CBC and the Elephant diffuser", linux(4));
    r.check(
        "bitlocker: a file system made and written by DerpOS (XTS, Elephant) reads back after lock and unlock",
        derpfs(8, &text1) && derpfs(19, &text2),
    );
    r.check(
        "bitlocker: the metadata and the BitLocker boot sector are unchanged, the text is not on the disk in plain form",
        kept,
    );
}
