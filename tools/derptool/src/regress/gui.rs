//! gui

mod common;
mod controls;
mod files;
mod keys;
mod menus;
mod resize;

use super::*;

pub use files::*;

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
            "move:850,426",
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
    // off-screen GDI first: what the same program printed on Windows
    let gdi: Vec<String> = include_str!("windows/gdi.txt").lines().map(|l| format!("expect:{l}")).collect();
    let mut steps = vec!["cmd:mount d0p1", "type:gui", "wait:2", "type:run winstd.exe gdi", "wait:3"];
    steps.extend(gdi.iter().map(String::as_str));
    // positions, messages, DIB sections and bitmaps: also as on Windows
    let winpos: Vec<String> = include_str!("windows/winpos.txt").lines().map(|l| format!("expect:{l}")).collect();
    steps.extend(["type:run winstd.exe winpos", "wait:3"]);
    steps.extend(winpos.iter().map(String::as_str));
    // a worker closes the window by SendMessage: the quit of its procedure ends the loop of the window's thread
    steps.extend(["type:run winstd.exe sentquit", "wait:3", "expect:sentquit: main quit 3 worker quit false"]);
    // a window the user maximises, restores, resizes by its corner, drags and turns the wheel over
    steps.extend([
        "type:run winstd.exe sizes",
        "expect:sizes: size 400x200 kind 0",
        "expect:sizes: move 108,131",
        "wait:1",
        "move:477,120",
        "click",
        "expect:sizes: size 1276x744 kind 2",
        "expect:sizes: move 2,24",
        "wait:1",
        "move:1247,13",
        "click",
        "expect:sizes: move 108,131",
        "wait:1",
        "move:501,326",
        "down",
        "move:601,376",
        "up",
        "expect:sizes: size 500x250 kind 0",
        "wait:1",
        "move:200,118",
        "down",
        "move:250,148",
        "up",
        "expect:sizes: move 158,161",
        "wait:1",
        "move:300,300",
        "wheel:1",
        "expect:sizes: wheel 120 at 300,300",
        "type:q",
        "expect:sizes: end [150, 130, 666, 419] erased true",
    ]);
    steps.extend([
        "type:run winstd.exe gui",
        "wait:3",
        "expect:foreign window refused",
        "move:186,241",
        "click",
        "wait:1",
        "move:136,293",
        "click",
        "wait:1",
        "type:hi",
        "wait:1",
        "move:146,317",
        "click",
        "wait:1",
        "move:386,177",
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
    ]);
    let (ok, _) = r.gui("gui", Some(&udisk), &steps);
    r.check("desktop: a Windows program opens a window, gets clicks and keys", ok);
    // the same for a 32 bit program, which checks the answers and the structures itself (`pe32/window.rs`)
    let (ok, out) = r.gui(
        "gui-win32",
        Some(&udisk),
        &[
            "cmd:mount d0p1",
            "type:gui",
            "wait:2",
            "type:run z32win.exe",
            "expect:window: common controls",
            "expect:window: bad arguments refused",
            "expect:window: created",
            "expect:window: painted",
            "expect:window: timer procedure",
            "wait:1",
            "shot:win32-window",
            "move:308,191",
            "click",
            "expect:window: click",
            "move:188,246",
            "click",
            "expect:window: button",
            "type:q",
            "expect:window: destroyed",
            "expect:window: loop ended",
            "expect:exit code 7",
            // again: a window procedure that sends itself messages without end ends the program, not the kernel
            "type:run z32win.exe",
            "new:window: created",
            "wait:2",
            "type:d",
            "expect:nests its calls too deeply",
        ],
    );
    r.check(
        "desktop: a 32 bit Windows program opens a window, paints, runs its message loop and gets input",
        ok && out.contains("window: timer\r") || ok && out.contains("window: timer\n"),
    );
    // a 32 bit program's menu and dialog from its resources, its accelerator and a message box (`pe32/window/dialog.rs`)
    let (ok, _) = r.gui(
        "gui-win32-dialog",
        Some(&udisk),
        &[
            "cmd:mount d0p1",
            "type:gui",
            "wait:2",
            "type:run z32dlg.exe",
            "expect:dlg: bad arguments refused",
            "expect:dlg: created",
            "wait:2",
            "key:alt-c",
            "wait:1",
            "key:f",
            "expect:dlg: menu",
            "key:ctrl-r",
            "expect:dlg: accelerator",
            "expect:dlg: initialized",
            "wait:2",
            "shot:win32-dialog",
            "key:ret",
            "expect:dlg: dialog answered",
            "wait:2",
            "shot:win32-messagebox",
            "key:ret",
            "expect:dlg: box answered",
            "expect:dlg: loop ended",
            "expect:exit code 9",
        ],
    );
    r.check("desktop: a 32 bit Windows program's menu, accelerator, dialog from resources and message box", ok);
    // exceptions out of a window procedure, caught outside (`userland/windows/c32/c32eh.cpp`)
    let steps = ["cmd:mount d0p1", "type:gui", "wait:2", "type:run z32eh.exe", "expect:left window procedure 600"];
    let works = !crate::c32::available() || r.gui("gui-win32-seh", Some(&udisk), &steps).0;
    r.check("desktop: exceptions leave a 32 bit window procedure, more often than its calls may nest", works);
    // message boxes: Enter takes the default button, Escape cancels, a click chooses
    let (ok, _) = r.gui(
        "gui",
        Some(&udisk),
        &[
            "cmd:mount d0p1",
            "type:gui",
            "wait:2",
            "type:run winstd.exe msgbox",
            "wait:3",
            "shot:win-messagebox",
            "key:ret",
            "expect:msgbox: 1 answered 7",
            "wait:2",
            "key:esc",
            "expect:msgbox: 2 answered 2",
            "wait:2",
            "key:esc",
            "wait:1",
            "move:193,147",
            "click",
            "expect:msgbox: 3 answered 6",
        ],
    );
    r.check("desktop: MessageBox of a Windows program waits for a button", ok);
    // a 16 bit program: its message loop, painting, a click and keys, and the end through WM_DESTROY
    let (ok, _) = r.gui(
        "gui",
        Some(&udisk),
        &[
            "cmd:mount d0p1",
            "type:gui",
            "wait:2",
            "type:run znewin.exe",
            "expect:win16: created",
            "expect:win16: painted",
            "wait:1",
            "shot:win16-window",
            "move:250,200",
            "click",
            "expect:win16: click",
            "type:x",
            "expect:win16: key",
            "type:q",
            "expect:win16: destroyed",
            "expect:exit code 7",
        ],
    );
    r.check("desktop: a 16 bit Windows program opens a window and runs its message loop", ok);
    // its menu and controls: the menu opens a dialog, typing and Space fill it, Enter presses OK; a click on the button
    // opens it again, Escape cancels; the menu's Exit ends the program
    let (ok, _) = r.gui(
        "gui-win16-dialog",
        Some(&udisk),
        &[
            "cmd:mount d0p1",
            "type:gui trace",
            "wait:2",
            "type:run znedlg.exe",
            "expect:gui: program window",
            "wait:2",
            "shot:win16-menu",
            "key:alt-f",
            "new:gui: menu opened",
            "key:o",
            "expect:win16: dialog returned -1",
            "expect:win16: text 1024",
            "expect:win16: close refused",
            "wait:2",
            "key:ret",
            "expect:win16: calm",
            "expect:win16: nested returned 5",
            "expect:win16: dialog open 4660",
            "wait:2",
            "key:a",
            "key:b",
            "key:tab",
            "key:spc",
            "wait:1",
            "shot:win16-dialog",
            "key:ret",
            "expect:win16: ok name=ab check=1 list=1",
            "expect:win16: dialog returned 42",
            "move:170,167",
            "click",
            "expect:win16: button 103",
            "new:win16: dialog open 4660",
            "wait:2",
            "key:esc",
            "expect:win16: dialog returned 9",
            "wait:1",
            "key:alt-f",
            "new:gui: menu opened",
            "key:x",
            "expect:win16: menu destroyed",
            "expect:exit code 7",
        ],
    );
    r.check("desktop: a 16 bit Windows program's menu, button, modal dialog and controls", ok);
    menus::check(r, &udisk);
    keys::check(r, &udisk);
    common::check(r, &udisk);
    controls::check(r, &udisk);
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
    resize::check(r);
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
