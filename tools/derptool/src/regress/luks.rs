//! luks: a LUKS1 container made by qemu-img (an implementation that is not ours) around the FAT32 partition of a
//! test disk; DerpOS unlocks it with the passphrase and reads the files.

use super::*;
use std::io::{Read, Seek, SeekFrom};

pub const PASS: &str = "derp-pass";

/// The bytes of partition 1 of a GPT disk image.
fn first_partition(disk: &Path) -> std::io::Result<Vec<u8>> {
    let mut f = fs::File::open(disk)?;
    let mut entry = [0u8; 48];
    f.seek(SeekFrom::Start(2 * 512))?;
    f.read_exact(&mut entry)?;
    let number = |at: usize| u64::from_le_bytes(entry[at..at + 8].try_into().unwrap());
    let (first, last) = (number(32), number(40));
    let mut data = vec![0; ((last - first + 1) * 512) as usize];
    f.seek(SeekFrom::Start(first * 512))?;
    f.read_exact(&mut data)?;
    Ok(data)
}

pub fn g_luks(r: &mut R) {
    let disk = luks_disk(r, "luks.img");
    let unlock = |password: &str| {
        vec![
            Step::N(b"unlock d0p1\r".to_vec()),
            Step::A("Passphrase: ", 20.0),
            Step::N(format!("{password}\r").into_bytes()),
            Step::U("derp> ", 90.0),
        ]
    };
    let mut steps = steps!["lsblk"];
    steps.extend(unlock("wrong-pass"));
    steps.extend(steps!["mount d0p1"]);
    steps.extend(unlock(PASS));
    steps.extend(steps!["mount d0p1", "cat hello.txt", "lock", "lsblk"]);
    let o = r.boot(r.attach("ahci", &base(&disk)), steps);
    let all: String = (0..12).map(|i| o[i].clone()).collect();
    r.check(
        "luks: a locked volume is named and does not mount",
        o[0].contains("LUKS") && all.matches("mounted d0p1").count() == 1,
    );
    r.check("luks: a wrong passphrase is refused", all.contains("wrong passphrase"));
    r.check("luks: the right one unlocks, files can be read", all.contains("Hello from FAT32!"));
    r.check(
        "luks: lock forgets the keys",
        all.rfind("[LUKS").is_some_and(|at| at > all.find("unlocked d0p1").unwrap_or(0)),
    );
}

/// A disk image `name` in the work folder: an MBR with one partition holding a LUKS1 container (passphrase `PASS`)
/// around the FAT32 partition of a fresh test disk (it has `hello.txt`).
pub fn luks_disk(r: &mut R, name: &str) -> PathBuf {
    let source = r.new_disk(&format!("plain-{name}"));
    let plain = r.work.join(format!("plain-{name}.fat"));
    let container = r.work.join(format!("secret-{name}.luks"));
    let disk = r.work.join(name);
    let _ = fs::remove_file(&disk);
    let written = first_partition(&source).and_then(|data| fs::write(&plain, data));
    let qemu_img = r.qemu_dir.join(if cfg!(windows) { "qemu-img.exe" } else { "qemu-img" });
    // an installed qemu-img when the QEMU directory has none (Linux packages)
    let qemu_img = if qemu_img.is_file() { qemu_img } else { PathBuf::from("qemu-img") };
    let made = r
        .cmd(&qemu_img)
        .args(["convert", "--object", &format!("secret,id=s,data={PASS}"), "-f", "raw", "-O", "luks"])
        .args(["-o", "key-secret=s,iter-time=10", &s_(&plain), &s_(&container)])
        .status();
    if written.is_err() || !made.is_ok_and(|s| s.success()) {
        r.say("luks: cannot make the container with qemu-img".to_string());
    }
    r.tool_ok("mbrwrap", &[s_(&container), s_(&disk)]);
    disk
}
