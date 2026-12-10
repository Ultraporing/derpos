//! luks-write: writing through unlocked LUKS volumes. A LUKS1 container made by qemu-img around a FAT32 (512-byte
//! sectors) and the cryptsetup-made LUKS2 argon2id fixture (4096-byte sectors) padded to 4 MiB (its data segment
//! is "dynamic": it grows with the volume) and formatted as DerpFS through the decrypted view, whose blocks start
//! one 512-byte sector in, so most writes cover parts of a 4096-byte sector (read, change, encrypt, write).
//! Each file is read back after `lock` and a new `unlock`, so it comes from the disk through the decryption that
//! is checked against cryptsetup. Afterwards, from outside: the header and the key slots are byte for byte the
//! same, and the written text is nowhere in the image in plain form.
//!
//! The other direction (cryptsetup opens what DerpOS wrote) needs the Alpine VM and is too slow for every run; it
//! was done once, see docs/security.md "Encrypted volumes".

use super::*;

const TEXT1: &str = "derp-luks1-write-ok";
const TEXT2: &str = "derp-luks2-write-ok";
/// The data segment of the LUKS2 fixture starts here (bytes): header copies and key slots before it.
const LUKS2_DATA: usize = 294912;

/// The first sector of partition 1 of an MBR disk image.
fn partition_start(img: &[u8]) -> usize {
    img.get(0x1C6..0x1CA).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize * 512)
}

fn read(path: &Path) -> Vec<u8> {
    fs::read(path).unwrap_or_default()
}

fn contains(hay: &[u8], needle: &str) -> bool {
    hay.windows(needle.len()).any(|w| w == needle.as_bytes())
}

pub fn g_luks_write(r: &mut R) {
    let one = luks_disk(r, "luks-write1.img");
    let mut container = fixture("luks2-argon2id.img");
    container.resize(4 << 20, 0);
    let two = disk(r, "luks-write2", &container);
    let (before1, before2) = (read(&one), read(&two));
    let mut extra = Vec::new();
    for (n, d) in [&one, &two].iter().enumerate() {
        extra.extend(sv!["-drive", format!("format=raw,file={},if=none,id=w{n}", base(d)), "-device"]);
        extra.push(format!("ide-hd,drive=w{n},bus=ide.{n}"));
    }
    let pass = super::luks::PASS;
    let mut steps = steps!["lsblk"];
    steps.extend(unlock("d0p1 -w", pass));
    steps.extend(steps![format!("write secret.txt {TEXT1}").as_str(), "umount", "lock"]);
    steps.extend(unlock("d0p1", pass));
    steps.extend(steps!["mount d0p1", "cat secret.txt", "cat hello.txt", "lock"]);
    steps.extend(unlock("d1p1", pass));
    steps.extend(steps!["mkfs d1p1 --force", "mount d1p1 -w", format!("write secret.txt {TEXT2}").as_str(), "umount"]);
    steps.extend(steps!["lock d1p1"]);
    steps.extend(unlock("d1p1", pass));
    steps.extend(steps!["mount d1p1", "cat secret.txt", "lock"]);
    let o = r.boot(extra, steps);
    let (after1, after2) = (read(&one), read(&two));

    // the LUKS1 header ends where its payload starts (big-endian sector number at byte 104 of the header)
    let start1 = partition_start(&before1);
    let payload1 = before1
        .get(start1 + 104..start1 + 108)
        .map_or(0, |b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize * 512);
    let start2 = partition_start(&before2);
    let same = |a: &[u8], b: &[u8], from: usize, len: usize| {
        len > 0 && a.len() == b.len() && a.get(from..from + len).is_some_and(|x| Some(x) == b.get(from..from + len))
    };
    let changed = |a: &[u8], b: &[u8], from: usize| a.len() == b.len() && a.get(from..) != b.get(from..);

    r.check(
        "luks-write: unlock -w mounts the decrypted LUKS1 volume read-write",
        o[1].contains("unlocked d0p1") && o[1].contains("read-write"),
    );
    r.check(
        "luks-write: LUKS1 (512-byte sectors): a written file reads back after lock and unlock",
        o[5].contains(TEXT1),
    );
    r.check("luks-write: LUKS1: the files that were there stay readable", o[6].contains("Hello from FAT32!"));
    r.check(
        "luks-write: LUKS2 (4096-byte sectors, partial sectors): mkfs, write, read back after lock and unlock",
        o[8].contains("unlocked d1p1") && o[9].contains("read-write") && o[14].contains(TEXT2),
    );
    r.check(
        "luks-write: the LUKS1 and LUKS2 headers and key slots are unchanged",
        same(&before1, &after1, start1, payload1) && same(&before2, &after2, start2, LUKS2_DATA),
    );
    r.check(
        "luks-write: the data areas changed, the written text is not on the disk in plain form",
        changed(&before1, &after1, start1 + payload1)
            && changed(&before2, &after2, start2 + LUKS2_DATA)
            && !contains(&after1, TEXT1)
            && !contains(&after2, TEXT2),
    );
}
