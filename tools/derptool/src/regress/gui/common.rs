//! The combo box, progress bar and status bar of a Windows program, the default button of a dialog and a `MENUEX`
//! menu (`winstd.exe common`, #240).

use super::super::*;

pub(super) fn check(r: &mut R, udisk: &std::path::Path) {
    let (ok, _) = r.gui(
        "gui-common240",
        Some(udisk),
        &[
            "cmd:mount d0p1",
            "type:gui trace",
            "wait:2",
            "type:run winstd.exe common",
            "expect:common: init true",
            "expect:common: combo 3 0 Blue Red",
            "expect:common: progress 40 10 40",
            "expect:common: status ready / second part",
            "expect:gui: program window",
            "wait:2",
            "shot:win-common",
            // the button steps the progress bar: 10, 25, 40, and past the end from the start
            "move:548,203",
            "click",
            "expect:common: step 25",
            "click",
            "expect:common: step 40",
            "click",
            "expect:common: step 15",
            // below its field a closed combo box is not there: the click is the window's
            "move:388,261",
            "click",
            "expect:common: window click",
            // the combo box opens its list over the other controls; a click on the third row chooses it
            "move:388,202",
            "click",
            "expect:common: dropped 1",
            "wait:1",
            "shot:win-combo",
            "move:384,255",
            "click",
            "expect:common: chose Blue",
            "expect:common: closed 0",
            // by keyboard: up, then the list opens with Space, moves and closes with Enter
            "key:up",
            "expect:common: chose Green",
            "key:spc",
            "new:common: dropped 1",
            "key:up",
            "expect:common: chose Red",
            "key:ret",
            "new:common: closed 0",
            // Tab leaves no list behind: q still reaches the window
            "move:600,330",
            "click",
            "key:m",
            "expect:common: menuex 2 3 201 2048 true 8",
            // the dialog: DM_GETDEFID and DM_SETDEFID, a combo box of the template
            "key:d",
            "expect:common: default 534b0007 534b0001",
            "wait:2",
            "key:spc",
            "key:down",
            "expect:common: dialog chose One",
            "key:down",
            "expect:common: dialog chose Two",
            "key:ret",
            "wait:1",
            "key:ret",
            "expect:common: dialog answered 1",
            "wait:1",
            "key:h",
            "expect:common: refused -1 -1 3 still here",
            "expect:common: shown 0 1 0",
            "expect:common: range 0 40",
            "key:q",
            "expect:common: end",
        ],
    );
    r.check("desktop: combo box, progress bar, status bar and MENUEX of a Windows program", ok);
}
