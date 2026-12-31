//! gui-theme: the rat desktop theme (#29) and the German desktop texts (#22). The theme and the language are set from
//! the terminal window while the desktop runs; it reports the theme it draws with `gui: theme <name>` under
//! `gui trace`. Its screenshots match docs/screenshots/start-menu-rat.png and start-menu-de.png.

use super::*;

pub fn g_gui_theme(r: &mut R) {
    let (ok, out) = r.gui(
        "gui-theme",
        None,
        &[
            "type:gui trace",
            "wait:3",
            "type:settings set desktop_theme rat",
            "expect:gui: theme rat",
            "wait:2",
            "shot:desktop-rat",
            "key:meta_l",
            "expect:gui: start menu open",
            "wait:1",
            "shot:start-menu-rat",
            "key:esc",
            "type:settings set desktop_theme classic",
            "expect:gui: theme classic",
            "type:locale language de",
            "wait:2",
            "key:meta_l",
            "expect:gui: start menu open: Task Manager, Terminal",
            "wait:1",
            "shot:start-menu-de",
            "key:esc",
            "type:date +%A",
            "wait:1",
            "type:locale language en",
            "wait:1",
            "type:settings set desktop_theme nosuch",
            "wait:1",
            "type:settings get desktop_theme",
            "wait:1",
            "key:ctrl-alt-q",
        ],
    );
    r.check(
        "desktop theme: the rat theme is drawn at once and classic comes back (#29)",
        ok && out.find("gui: theme rat").is_some_and(|rat| out.rfind("gui: theme classic").is_some_and(|c| c > rat)),
    );
    r.check(
        "desktop theme: an unknown theme is refused and the value stays classic",
        out.contains("allowed: classic or rat") && out.lines().any(|l| l.trim() == "classic"),
    );
}

/// Two mounted volumes, then the rat theme and German: the explorer marks both volumes, takes the theme's colours
/// (checked in the screenshot) and its wider German buttons answer where only they reach (#69).
pub fn g_gui_marks(r: &mut R) {
    let (ok, out) = r.gui(
        "gui-marks",
        None,
        &[
            "cmd:mkfs d0p2 --force",
            "cmd:mount d0p1 -w",
            "cmd:write note.txt hello",
            "cmd:mount d0p2 /data -w",
            "type:gui trace",
            "expect:gui: places mounted d0p1=rw*, d0p2=rw",
            "type:settings set desktop_theme rat",
            "expect:gui: theme rat",
            "type:locale language de",
            "wait:2",
            "move:600,600",
            "shot:explorer-rat-de",
            "screen:side:1280x800:E8DED4:2000",
            "screen:panel:1280x800:D8CCC0:2000",
            "move:850,210",
            "click",
            "move:1180,153", // "Umbenennen" reaches here, "Rename" ends at 1150
            "click",
            "expect:gui: explorer renaming",
            "key:ret",
            // the German menu is wider: its Properties entry reaches where the English one has ended
            "move:850,228",
            "rclick",
            "expect:gui: context menu file note.txt: Open, Edit, Rename, Delete, Properties",
            "wait:1",
            "shot:context-menu-de",
            "move:973,320",
            "click",
            "expect:gui: message Properties: note.txt  Type: Text",
            "wait:1",
            "shot:properties-de",
            "key:ret",
            "move:300,250", // over the terminal's text
            "new:gui: pointer text",
            "wait:1",
            "shot:pointer-text-rat",
            "move:600,600",
            "new:gui: pointer arrow",
            "move:664,270", // the left edge: it stops where the German buttons still fit
            "down",
            "move:1100,270",
            "up",
            "expect:gui: window sized 556x360 at 716,90",
            "move:716,270",
            "down",
            "move:664,270",
            "up",
            "expect:gui: window sized 608x360 at 664,90",
            "move:700,186", // the second place: mounted read-write in the background
            "click",
            "expect:gui: places mounted d0p2=rw*, d0p1=rw",
            "type:settings set desktop_theme classic",
            "type:locale language en",
            "wait:1",
            "key:ctrl-alt-q",
        ],
    );
    r.check("desktop explorer: every mounted volume is marked and keeps its write access (#69)", ok);
    r.check(
        "desktop explorer: the rat theme colours the widgets, the German buttons and menu fit (#69)",
        ok && out.contains("gui: explorer renaming"),
    );
}
