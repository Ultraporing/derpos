//! Linux programs' windows on the desktop (`kernel/src/process/wayland/`): the raw protocol client of the std test
//! program, and what a hostile client gets.

use super::*;

/// The client's window is the first program window: its content starts at (122, 84).
pub fn g_gui_wayland(r: &mut R) {
    let udisk = r.udisk.clone();
    let (ok, _) = r.gui(
        "gui",
        Some(&udisk),
        &[
            "cmd:mount d0p1",
            "cmd:gui trace",
            "type:gui",
            "wait:2",
            "type:run musl.elf wayland",
            "expect:gui: program window",
            "expect:wayland: keymap ok",
            "expect:wayland: keyboard entered",
            "wait:1",
            "key:a",
            "expect:wayland: key 30 up",
            "move:200,150",
            "expect:wayland: pointer entered",
            "click",
            "expect:wayland: button 272 up",
            "key:c",
            "expect:wayland: pasted 'copied text'",
            "wait:1",
            "shot:wayland-window",
            // the corner is dragged: the client draws the new size
            "move:438,280",
            "down",
            "move:520,340",
            "up",
            "expect:wayland: resized",
            "wait:1",
            "shot:wayland-resized",
            // the close button
            "move:512,72",
            "click",
            "expect:wayland: closed after",
        ],
    );
    r.check("desktop: a Wayland client's window gets keys, pointer, clipboard and a new size", ok);
    let steps = ["cmd:mount d0p1", "type:gui", "wait:2", "type:run musl.elf wayland hostile"];
    let mut steps = steps.to_vec();
    steps.extend(["expect:wayland hostile: flood and a cut file true"]);
    let (done, out) = r.gui("hostile", Some(&udisk), &steps);
    let all = out.contains("wayland hostile: 12 of 12 refused") && out.contains("wayland hostile: pipe as pool true");
    r.check("desktop: a hostile Wayland client is refused and the desktop goes on", done && all);
}
