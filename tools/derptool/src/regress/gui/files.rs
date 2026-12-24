//! The desktop's file browser, explorer and editor.

use super::*;

pub fn g_gui_dnd(r: &mut R) {
    // drag and drop in the desktop's file browser: drop note.txt on the folder box
    let (ok, out) = r.gui(
        "gui",
        None,
        &[
            "cmd:mount d0p1 -w",
            "cmd:write note.txt hello",
            "cmd:mkdir box",
            "type:gui",
            "wait:2",
            "move:850,228",
            "down",
            "move:850,200",
            "move:850,174",
            "up",
            "wait:1",
            "key:ctrl-alt-q",
            "wait:1",
            "cmd:cat /box/note.txt",
            "expect:hello",
            "cmd:ls /",
            "expect:box",
        ],
    );
    let after = out.rsplit("derp> ls /").next().unwrap_or("");
    r.check("desktop file browser: drag and drop moves a file", ok && !after.contains("note.txt"));
}

pub fn g_gui_editor(r: &mut R) {
    // the desktop's text editor: open a file with the mouse, type, save with Ctrl+S
    let (ok, _) = r.gui(
        "gui",
        None,
        &[
            "cmd:mount d0p1 -w",
            "cmd:write note.txt hello",
            "type:gui",
            "wait:2",
            "move:850,210",
            "click",
            "wait:1",
            "click",
            "wait:1",
            "key:end",
            "key:shift-1",
            "key:home",
            "key:a",
            "key:b",
            "key:ctrl-s",
            "wait:1",
            "key:ctrl-alt-q",
            "wait:1",
            "cmd:cat note.txt",
            "expect:abhello!",
        ],
    );
    r.check("desktop editor edits and saves a file", ok);
}

pub fn g_gui_rename(r: &mut R) {
    // renaming in the desktop's file browser: select a file, press Rename, append a letter, Enter
    let (ok, _) = r.gui(
        "gui",
        None,
        &[
            "cmd:mount d0p1 -w",
            "cmd:write note.txt hello",
            "type:gui trace",
            "expect:gui: terminal 1 opened",
            "move:850,210",
            "click",
            "move:1110,153",
            "click",
            "expect:gui: explorer renaming note.txt",
            "key:x",
            "key:ret",
            "expect:gui: explorer renamed to note.txtx",
            "key:ctrl-alt-q",
            "expect:back in text mode",
            "cmd:cat note.txtx",
            "expect:\nhello",
            "cmd:ls",
            "new:note.txtx",
        ],
    );
    r.check("desktop file browser renames a file", ok);
}

pub fn g_gui_explorer(r: &mut R) {
    // places sidebar: mount read-only by a click, list the files, read-only refuses writes, eject, mount read-write
    let udisk = r.udisk.clone();
    let (ok, _) = r.gui(
        "gui",
        Some(&udisk),
        &[
            "type:gui trace",
            "wait:2",
            "move:740,150",
            "click",
            "expect:gui: explorer mounted d0p1 FAT32 ro",
            "expect:gui: explorer dir /:",
            "expect:HELLO.TXT",
            "move:1110,153",
            "click",
            "expect:gui: message Read-only",
            "key:ret",
            "move:815,147",
            "click",
            "expect:gui: explorer unmounted",
            "move:678,434",
            "click",
            "move:740,150",
            "click",
            "expect:gui: explorer mounted d0p1 FAT32 rw",
            "move:815,147",
            "click",
            "expect:gui: explorer unmounted",
        ],
    );
    r.check("desktop explorer: mount from the places, files shown, read-only refuses writes, eject", ok);
}

pub fn g_gui_locked(r: &mut R) {
    // a BitLocker volume asks for its password (this one is only a signature, so the unlock is refused); APFS (also only a signature) is
    // greyed out and refused with a message box (the first two places)
    let det = detect_disk(r);
    let (ok, _) = r.gui(
        "gui",
        Some(&r.work.join(det)),
        &[
            "type:gui trace",
            "wait:2",
            "move:740,150",
            "click",
            "expect:gui: unlock d0p1: passphrase asked",
            "type:xq7zv9",
            "expect:gui: unlock refused: BitLocker",
            "key:esc",
            "expect:gui: unlock cancelled",
            "move:740,190",
            "click",
            "expect:gui: message Cannot open d0p2: APFS: damaged APFS",
            "key:ret",
            "expect:gui: clock", // still running
        ],
    );
    r.check("desktop explorer: encrypted and unsupported volumes are refused with a message", ok);
}
