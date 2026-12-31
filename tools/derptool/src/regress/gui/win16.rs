//! The 16 bit Windows test programs on the desktop (`ZNEWIN`, `ZNEDLG`, `ZNEMDL`).

use super::super::*;

pub(super) fn check(r: &mut R, udisk: &std::path::Path) {
    // a 16 bit program: its message loop, painting, a click and keys, and the end through WM_DESTROY
    let (ok, _) = r.gui(
        "gui",
        Some(udisk),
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
        Some(udisk),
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
    // a modeless dialog in the program's own loop: WM_CLOSE cancels it, typing and Enter press OK; Ctrl+O makes it
    // again, F5 moves the window and ends the program
    let (ok, _) = r.gui(
        "gui-win16-modeless",
        Some(udisk),
        &[
            "cmd:mount d0p1",
            "type:gui trace",
            "wait:2",
            "type:run znemdl.exe",
            "expect:win16: modeless init 1",
            "expect:win16: modeless cancel",
            "wait:2",
            "key:a",
            "key:b",
            "shot:win16-modeless",
            "key:ret",
            "expect:win16: modeless ok ab",
            "expect:win16: modeless destroyed",
            "wait:2",
            "key:ctrl-o",
            "expect:win16: accelerator ctrl+o",
            "expect:win16: modeless init 2",
            "new:win16: modeless cancel",
            "expect:win16: second closed",
            "wait:2",
            "key:f6",
            "wait:1",
            "key:f5",
            "expect:win16: accelerator f5",
            "expect:win16: moved",
            "expect:win16: sized",
            "expect:win16: modeless init 3",
            "new:win16: dialog destroyed",
            "expect:win16: main destroyed",
            "expect:exit code 9",
        ],
    );
    r.check("desktop: a 16 bit Windows program's modeless dialog, accelerators and MoveWindow", ok);
}
