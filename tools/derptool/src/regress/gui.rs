//! gui

use super::*;

pub fn g_gui_bgterm(r: &mut R) {
    let udisk = r.udisk.clone();
    let (ok, _) = r.gui(
        "gui",
        Some(&udisk),
        &[
            "cmd:mount d0p1",
            "type:gui",
            "wait:2",
            "type:run musl.elf ls / &",
            "expect:[1] musl.elf finished",
            "type:ps",
            "expect:HELLO.TXT",
            "expect:done (0)",
        ],
    );
    r.check("background program from the desktop terminal", ok);
}

pub fn g_gui_keys(r: &mut R) {
    // Esc does not leave the desktop: it goes to the program in the terminal window (keys come through the
    // PS/2 keyboard here). Ctrl+C stops a program there, Ctrl+Alt+Q leaves the desktop.
    let udisk = r.udisk.clone();
    let (ok, out) = r.gui(
        "gui",
        Some(&udisk),
        &[
            "cmd:mount d0p1",
            "type:gui",
            "wait:2",
            "key:esc",
            "type:echo still-in-the-desktop",
            "expect:still-in-the-desktop",
            "type:run demo.elf keys",
            "expect:raw mode",
            "key:esc",
            "expect:key 1b",
            "key:a",
            "expect:key 61",
            "key:q",
            "expect:bye",
            "type:run demo.elf spin",
            "expect:spinning",
            "key:ctrl-c",
            "expect:exit code 130",
            "key:ctrl-alt-q",
            "wait:1",
            "cmd:echo back-in-text-mode",
            "expect:back-in-text-mode",
        ],
    );
    // the desktop was left once, by the chord and after the program had been stopped: not by Esc earlier
    let left = out.matches("back in text mode").count() == 1
        && out.rfind("back in text mode") > out.rfind("exit code 130")
        && out.rfind("exit code 130").is_some();
    r.check("desktop: Esc goes to the program, Ctrl+Alt+Q leaves, Ctrl+C stops it", ok && left);

    // the emergency stop in text mode: a program that has turned the signal keys off cannot be stopped by
    // Ctrl+C (it reads byte 3), but Ctrl+Alt+Del ends it
    let (ok, out) = r.gui(
        "gui",
        Some(&udisk),
        &[
            "cmd:mount d0p1",
            "type:run demo.elf keys nosig",
            "expect:raw mode",
            "key:ctrl-c",
            "expect:key 03",
            "key:ctrl-alt-delete",
            "expect:exit code 130",
            "cmd:echo shell-is-back",
            "expect:shell-is-back",
        ],
    );
    r.check("Ctrl+Alt+Del ends a program that has turned Ctrl+C off", ok && !out.contains("bye"));
}

pub fn g_gui_second(r: &mut R) {
    let (ok, _) = r.gui(
        "gui",
        None,
        &[
            "type:gui",
            "wait:2",
            "type:echo first",
            "wait:1",
            "move:40,785",
            "click",
            "wait:1",
            "move:60,603",
            "click",
            "wait:1",
            "type:echo second",
            "wait:1",
            "move:140,785",
            "click",
            "wait:1",
            "type:echo again",
            "wait:1",
            "expect:first",
            "expect:second",
            "expect:again",
        ],
    );
    r.check("desktop: a second terminal window", ok);
}

pub fn g_gui_launch(r: &mut R) {
    let udisk = r.udisk.clone();
    let (ok, _) = r.gui(
        "gui",
        Some(&udisk),
        &[
            "cmd:mount d0p1",
            "type:gui",
            "wait:2",
            "move:850,390",
            "click",
            "wait:1",
            "click",
            "expect:Hello from Rust std on Windows",
        ],
    );
    r.check("desktop: opening a program in the file browser runs it", ok);
}

pub fn g_gui_win(r: &mut R) {
    let udisk = r.udisk.clone();
    let (ok, _) = r.gui(
        "gui",
        Some(&udisk),
        &[
            "cmd:mount d0p1",
            "type:gui",
            "wait:2",
            "type:run winstd.exe gui",
            "wait:3",
            "expect:foreign window refused",
            "move:200,194",
            "click",
            "wait:1",
            "move:150,246",
            "click",
            "wait:1",
            "type:hi",
            "wait:1",
            "move:160,270",
            "click",
            "wait:1",
            "move:400,130",
            "click",
            "wait:1",
            "button:2",
            "button:0",
            "button:2",
            "button:0",
            "button:4",
            "button:0",
            "move:1200,600",
            "wait:1",
            "key:shift",
            "wait:1",
            "type:q",
            "expect:buttons 1 edit \"hi\" checked 1 blit 2 keyup 16 right 2 middle 1 raw true",
            "expect:huge windows survived, some made true, refused some true",
        ],
    );
    r.check("desktop: a Windows program opens a window, gets clicks and keys", ok);
}

pub fn g_gui_bgout(r: &mut R) {
    let udisk = r.udisk.clone();
    let (ok, _) = r.gui(
        "gui",
        Some(&udisk),
        &[
            "cmd:mount d0p1",
            "type:gui",
            "wait:2",
            "type:run musl.elf sleep 2 &",
            "wait:1",
            "move:40,785",
            "click",
            "wait:1",
            "move:60,603",
            "click",
            "wait:1",
            "type:echo second",
            "expect:second",
            "expect:[1] musl.elf finished",
        ],
    );
    r.check("desktop: background output with a second terminal open", ok);
}

pub fn g_gui_block(r: &mut R) {
    let udisk = r.udisk.clone();
    // the program sleeps 15 s: the other terminal must answer meanwhile ("second" before "awake")
    let (ok, out) = r.gui(
        "gui",
        Some(&udisk),
        &[
            "cmd:mount d0p1",
            "type:gui",
            "wait:2",
            "type:run musl.elf sleep 15",
            "wait:1",
            "move:40,785",
            "click",
            "wait:1",
            "move:60,603",
            "click",
            "wait:1",
            "type:echo second",
            "expect:second",
            "expect:awake",
            "type:echo done",
            "expect:done",
        ],
    );
    let order = match (out.find("second"), out.find("awake")) {
        (Some(a), Some(b)) => a < b,
        _ => false,
    };
    r.check("desktop: a program in one terminal does not block another", ok && order);
}

pub fn g_gui_resize(r: &mut R) {
    let (ok, _) = r.gui(
        "gui",
        None,
        &[
            "type:gui",
            "wait:2",
            "type:help",
            "wait:1",
            "move:651,443",
            "down",
            "move:900,650",
            "move:1000,720",
            "up",
            "wait:1",
            "type:echo after resizing",
            "wait:1",
            "expect:after resizing",
        ],
    );
    r.check("desktop: terminal window can be resized", ok);
}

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
            "type:gui",
            "wait:2",
            "move:850,210",
            "click",
            "wait:1",
            "move:1110,153",
            "click",
            "wait:1",
            "key:x",
            "key:ret",
            "wait:1",
            "key:ctrl-alt-q",
            "wait:1",
            "cmd:cat note.txtx",
            "expect:hello",
            "cmd:ls",
            "expect:note.txtx",
        ],
    );
    r.check("desktop file browser renames a file", ok);
}

/// The clock lines the desktop reports with `gui trace`: "gui: clock HH:MM:SS YYYY-MM-DD".
fn clock_times(out: &str) -> Vec<String> {
    let mut times: Vec<String> = Vec::new();
    for line in out.lines() {
        if let Some(rest) = line.split("gui: clock ").nth(1) {
            let time = rest.split(' ').next().unwrap_or("").to_string();
            if times.last() != Some(&time) {
                times.push(time);
            }
        }
    }
    times
}

pub fn g_gui_start(r: &mut R) {
    // start menu: mouse, Win key, keyboard navigation, Esc closes only the menu; power menu; clock; Shell leaves
    let (ok, out) = r.gui(
        "gui",
        None,
        &[
            "type:settings set clock.seconds yes",
            "type:gui trace",
            "wait:3",
            "expect:gui: clock",
            "move:40,785",
            "click",
            "expect:gui: start menu open: Task Manager, Terminal, New terminal, File Explorer",
            "key:esc",
            "expect:gui: start menu closed",
            "type:echo desktop still here",
            "expect:desktop still here",
            "key:meta_l",
            "expect:gui: start menu open",
            "key:down",
            "key:down",
            "key:down",
            "key:down",
            "key:down",
            "key:down",
            "key:ret",
            "expect:gui: power menu open: Shell, Restart, Shut down",
            "key:esc",
            "key:esc",
            "expect:gui: start menu closed",
            "key:ctrl-esc",
            "expect:gui: start menu open",
            "key:esc",
            "expect:gui: start menu closed",
            "move:40,785",
            "click",
            "expect:gui: start menu open",
            "move:60,746",
            "click",
            "expect:gui: power menu open: Shell, Restart, Shut down",
            "wait:2",
            "move:300,693",
            "click",
            "expect:back in text mode",
        ],
    );
    let times = clock_times(&out);
    let digits = times.iter().all(|t| t.len() == 8 && t.chars().filter(char::is_ascii_digit).count() == 6);
    r.check("desktop: start menu, power menu and Shell entry", ok && out.contains("power menu open"));
    r.check("desktop: the taskbar clock shows digits that change every second", digits && times.len() >= 3);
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
    // a BitLocker volume asks for its password (this one is only a signature, so the unlock is refused); APFS is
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
            "expect:gui: message Cannot open d0p2: APFS (macOS",
            "key:ret",
            "expect:gui: clock", // still running
        ],
    );
    r.check("desktop explorer: encrypted and unsupported volumes are refused with a message", ok);
}

pub fn g_gui_frames(r: &mut R) {
    let udisk = r.udisk.clone();
    // minimise the terminal, bring it back from the taskbar, maximise it and give it its size again
    let (ok, _) = r.gui(
        "gui",
        Some(&udisk),
        &[
            "cmd:mount d0p1",
            "type:gui",
            "wait:2",
            "move:607,53",
            "click",
            "wait:1",
            "move:160,785",
            "click",
            "wait:1",
            "type:echo restored",
            "expect:restored",
            "move:627,53",
            "click",
            "wait:1",
            "move:1238,13",
            "click",
            "wait:1",
            "move:607,53",
            "click",
            "wait:1",
            "move:160,785",
            "click",
            "wait:1",
            "type:echo again",
            "expect:again",
        ],
    );
    r.check("desktop: minimise, restore from the taskbar and maximise", ok);
}
