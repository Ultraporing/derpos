//! luks2: LUKS2 containers made by the real cryptsetup (not by DerpOS's own code), unlocked and read, plus
//! damaged and hostile variants of them.
//!
//! tools/fixtures/luks2-*.img were made once with cryptsetup 2.8.8 in the Alpine VM (`derptool linuxvm --pkg
//! cryptsetup,dosfstools,mtools`); each holds a 64 KiB FAT12 (`mkfs.vfat`, `hello.txt` = "Hello from LUKS2!",
//! written through dm-crypt with `cryptsetup open` and dd):
//!
//!     O='--type luks2 --cipher aes-xts-plain64 --hash sha256 --luks2-metadata-size 16k
//!        --luks2-keyslots-size 256k --offset 576 -q'
//!     luks2-argon2id.img:       cryptsetup luksFormat $O --key-size 512 --pbkdf argon2id --pbkdf-memory 32768
//!                               --pbkdf-force-iterations 4 --pbkdf-parallel 4 --sector-size 4096   (derp-pass)
//!     luks2-pbkdf2-argon2i.img: cryptsetup luksFormat $O --key-size 256 --pbkdf pbkdf2
//!                               --pbkdf-force-iterations 1000 --sector-size 512                     (derp-pass)
//!                               cryptsetup luksAddKey --pbkdf argon2i --pbkdf-memory 32768
//!                               --pbkdf-force-iterations 4 --pbkdf-parallel 1                       (derp-argon2i)
//!
//! The variants are changed here: JSON text replaced in both copies with the checksums made again (so that the
//! metadata checks are reached, not the checksum check), or bytes damaged without a new checksum.

use super::sha::sha256;
use super::*;

const HEADER: usize = 16384;
const HELLO: &str = "Hello from LUKS2!";

pub(super) fn fixture(name: &str) -> Vec<u8> {
    let path = project_root().join("tools").join("fixtures").join(name);
    fs::read(&path).unwrap_or_else(|e| fatal(&format!("cannot read {}: {e}", path.display())))
}

/// Writes the SHA-256 of one header copy (at `at`) into its checksum field.
fn checksum(img: &mut [u8], at: usize) {
    img[at + 448..at + 512].fill(0);
    let sum = sha256(&img[at..at + HEADER]);
    img[at + 448..at + 480].copy_from_slice(&sum);
}

/// Replaces `from` by `to` in the JSON of both copies, pads with NUL, and makes the checksums again.
fn patch_json(img: &mut [u8], from: &str, to: &str) {
    for at in [0, HEADER] {
        let area = &mut img[at + 4096..at + HEADER];
        let end = area.iter().position(|&c| c == 0).unwrap_or(area.len());
        let text = String::from_utf8_lossy(&area[..end]).replacen(from, to, 1);
        area.fill(0);
        area[..text.len()].copy_from_slice(text.as_bytes());
        checksum(img, at);
    }
}

/// A disk image `name` with an MBR and the container as partition 1.
pub(super) fn disk(r: &R, name: &str, container: &[u8]) -> PathBuf {
    let (raw, disk) = (r.work.join(format!("{name}.luks")), r.work.join(format!("{name}.img")));
    let _ = fs::remove_file(&disk);
    if let Err(e) = fs::write(&raw, container) {
        fatal(&format!("cannot write {}: {e}", raw.display()));
    }
    r.tool_ok("mbrwrap", &[s_(&raw), s_(&disk)]);
    disk
}

pub(super) fn unlock(volume: &str, password: &str) -> Vec<Step> {
    vec![
        Step::N(format!("unlock {volume}\r").into_bytes()),
        Step::A("Passphrase: ", 20.0),
        Step::N(format!("{password}\r").into_bytes()),
        Step::U("derp> ", 180.0),
    ]
}

pub fn g_luks2(r: &mut R) {
    let a = fixture("luks2-argon2id.img");
    let b = fixture("luks2-pbkdf2-argon2i.img");
    let mut primary_bad = a.clone();
    primary_bad[0] ^= 0x55; // the magic of the primary copy: the secondary must be found without it
    let mut both_bad = primary_bad.clone();
    both_bad[HEADER + 4100] ^= 0x55;
    let mut null = a.clone();
    patch_json(
        &mut null,
        r#""encryption":"aes-xts-plain64","sector_size""#,
        r#""encryption":"cipher_null-ecb","sector_size""#,
    );
    let mut greedy = a.clone();
    patch_json(&mut greedy, r#""memory":32768"#, r#""memory":4194304"#);
    let mut repeated = a.clone();
    patch_json(&mut repeated, r#""tokens":{}"#, r#""tokens":{},"tokens":{}"#);
    let disks = [
        ("a", a),
        ("b", b),
        ("primary", primary_bad),
        ("both", both_bad),
        ("null", null),
        ("greedy", greedy),
        ("repeated", repeated),
    ];
    let mut extra = Vec::new();
    for (n, (name, data)) in disks.iter().enumerate() {
        let d = disk(r, &format!("luks2-{name}"), data);
        extra.extend(sv!["-drive", format!("format=raw,file={},if=none,id=l{n}", base(&d)), "-device"]);
        // six AHCI ports, the seventh disk on NVMe
        extra.push(if n < 6 {
            format!("ide-hd,drive=l{n},bus=ide.{n}")
        } else {
            format!("nvme,drive=l{n},serial=l{n}")
        });
    }
    let mut steps = steps!["lsblk"];
    steps.extend(unlock("d0p1", "wrong-pass"));
    steps.extend(unlock("d0p1", super::luks::PASS));
    steps.extend(steps!["mount d0p1", "cat hello.txt", "umount"]);
    steps.extend(unlock("d1p1", super::luks::PASS));
    steps.extend(steps!["mount d1p1", "cat hello.txt", "lock"]);
    steps.extend(unlock("d1p1", "derp-argon2i"));
    steps.extend(steps!["mount d1p1", "cat hello.txt", "lock"]);
    steps.extend(unlock("d2p1", super::luks::PASS));
    steps.extend(steps!["mount d2p1", "cat hello.txt", "lock"]);
    steps.extend(unlock("d3p1", super::luks::PASS));
    steps.extend(unlock("d4p1", super::luks::PASS));
    steps.extend(unlock("d5p1", super::luks::PASS));
    steps.extend(unlock("d6p1", super::luks::PASS));
    // the output of steps without a command is kept with the next command
    steps.extend(steps!["lsblk"]);
    let o = r.boot(extra, steps);
    // steps without a command are kept with the next command: o[1] has both unlocks of d0, o[13] the refusals
    let answer = |volume: &str| o[13].split("unlock ").find(|p| p.starts_with(volume)).unwrap_or("").to_string();
    let unlocked = |i: usize, volume: &str| o[i].contains(&format!("unlocked {volume}")) && o[i + 1].contains(HELLO);
    r.check("luks2: the volumes are named as LUKS", o[0].matches("LUKS").count() >= 3);
    r.check("luks2: a wrong passphrase is refused", o[1].contains("wrong passphrase"));
    r.check("luks2: argon2id (4096-byte sectors) unlocks, files can be read", unlocked(1, "d0p1"));
    r.check("luks2: pbkdf2 and argon2i slots unlock (512-byte sectors)", unlocked(4, "d1p1") && unlocked(7, "d1p1"));
    r.check("luks2: a damaged primary header falls back to the secondary copy", unlocked(10, "d2p1"));
    r.check("luks2: both header copies damaged is refused", answer("d3p1").contains("both header copies are damaged"));
    r.check("luks2: cipher_null is refused", answer("d4p1").contains("no cipher_null"));
    r.check("luks2: JSON with a repeated key is refused", answer("d6p1").contains("both header copies are damaged"));
    let greedy = answer("d5p1");
    r.check(
        "luks2: too much Argon2 memory is refused with a message",
        greedy.contains("needs 4096 MiB") && greedy.contains("not enough memory"),
    );
}
