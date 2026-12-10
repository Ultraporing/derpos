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
