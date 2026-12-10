//! gui-unlock: a LUKS1 volume (the qemu-img container of the luks group) unlocked from the explorer's places: a
//! click asks for the passphrase in a box (typed lines reach the desktop like keys), a wrong one is refused, the
//! right one mounts the decrypted view (read-write because the tick box was set first), the place menu locks it
//! again and offers Unlock... afterwards. The first place row is at y=150, the tick box at 678,434; menus open at
//! the pointer with entries 20 high starting 2 below it.

use super::*;

pub fn g_gui_unlock(r: &mut R) {
    let disk = luks_disk(r, "gui-unlock.img");
    let pass = format!("type:{}", super::luks::PASS);
    let steps = [
        "type:gui trace",
        "wait:2",
        "move:678,434", // Mount read-write
        "click",
        "move:740,150", // the locked volume
        "click",
        "expect:gui: unlock d0p1: passphrase asked",
        "type:wrong",
        "expect:gui: unlock refused: wrong passphrase",
        &pass,
        "expect:gui: explorer unlocked d0p1",
        "expect:gui: explorer mounted d0p1 FAT32 rw",
        "expect:gui: explorer dir /:",
        "move:740,150",
        "rclick",
        "expect:gui: place menu d0p1: Lock",
        "move:760,162",
        "click",
        "expect:gui: explorer locked d0p1",
        "move:740,150",
        "rclick",
        "expect:gui: place menu d0p1: Unlock...",
        "move:760,162",
        "click",
        "expect:gui: unlock d0p1: passphrase asked",
        "key:esc",
        "expect:gui: unlock cancelled",
        "key:ctrl-alt-q",
        "wait:1",
        "cmd:lsblk",
        "expect:LUKS",
    ];
    let (ok, out) = r.gui("gui-unlock", Some(&disk), &steps);
    // the passphrase was typed, so it is in the driver's own log of the steps: look only at DerpOS's lines
    let trace: String = out.lines().filter(|l| l.starts_with("gui: ")).collect::<Vec<_>>().join("\n");
    r.check("desktop explorer: Unlock... asks for the passphrase, refuses a wrong one, mounts the volume", ok);
    r.check(
        "desktop explorer: the passphrase is not in the trace, Lock forgets the key",
        ok && !trace.contains(super::luks::PASS)
            && !trace.contains("wrong\n")
            && trace.contains("explorer locked d0p1"),
    );
}
