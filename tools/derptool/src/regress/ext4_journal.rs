//! The ext4 journal: a write error in the middle of a checkpoint (QEMU's blkdebug) leaves what a crash after the
//! commit leaves, and the next read-write mount replays it.

use super::*;
use crate::disk::mkdisk::{LINUX_START, SECTOR};

const DISK: &str = "ext4j.img";

/// (the superblock says "needs recovery", start of the log in the journal superblock) as they are on the disk.
fn journal_state(path: &Path) -> Option<(bool, u32)> {
    let image = fs::read(path).ok()?;
    let part = LINUX_START * SECTOR;
    let flags = *image.get(part + 1024 + 0x60)?;
    // the journal mkext4 makes is the only block in the partition that starts like a journal superblock
    let head = image[part..].chunks_exact(4096).find(|b| b[..8] == [0xC0, 0x3B, 0x39, 0x98, 0, 0, 0, 4])?;
    Some((flags & 4 != 0, u32::from_be_bytes(head[0x1C..0x20].try_into().ok()?)))
}

pub fn g_ext4_journal(r: &mut R) {
    let disk = r.new_disk(DISK);
    r.tool_ok("mkext4", &[s_(&disk), "--journal".into()]);
    // block 1 of the volume (the group descriptors) is written by the checkpoint only
    let broken = format!(
        "driver=blkdebug,node-name=jd,image.driver=file,image.filename={DISK},inject-error.0.event=none,inject-error.0.iotype=write,\
         inject-error.0.errno=5,inject-error.0.sector={}",
        LINUX_START + 8
    );
    let o = r.boot(
        sv!["-blockdev", broken, "-device", "ide-hd,drive=jd,bus=ide.1"],
        steps!["mount d0p2 -w", "mkdir made", "write after.txt x"],
    );
    r.check(
        "ext4 journal: a failed checkpoint stops further writes",
        o[0].contains("(ext4) read-write") && o[2].contains("mount again to replay the journal"),
    );
    let dirty = journal_state(&disk);
    let o = r.boot(
        r.attach("ahci", &base(&disk)),
        steps![
            "mount d0p2",
            "mount d0p2 -w",
            "ls",
            "write made/new.txt after the replay",
            "mount d0p2",
            "cat made/new.txt"
        ],
    );
    r.check(
        "ext4 journal: a volume that needs recovery is not mounted read-only",
        dirty.is_some_and(|(recover, start)| recover && start != 0) && o[0].contains("needs recovery"),
    );
    r.check(
        "ext4 journal: mounting read-write replays the journal",
        o[1].contains("ext4: journal replayed") && o[1].contains("(ext4) read-write") && o[2].contains("made"),
    );
    r.check(
        "ext4 journal: writes after the replay work and leave the journal empty",
        o[5].contains("after the replay") && journal_state(&disk) == Some((false, 0)),
    );
}
