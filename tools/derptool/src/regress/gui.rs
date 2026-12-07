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
            "move:40,705",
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
            "type:q",
            "expect:buttons 1 edit \"hi\" checked 1",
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
            "move:40,705",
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
            "move:40,705",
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
            "move:683,443",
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
            "move:1032,153",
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
