//! Linux programs' windows on the desktop (`kernel/src/process/wayland/`): the raw protocol client of the std test
//! program, what a hostile client gets, and unmodified programs (`derptool wayland` builds them; without its disk the
//! checks of those are not run).

use super::*;
use std::path::Path;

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
            "expect:wayland: burst served",
            "expect:wayland: selection cleared",
            // Caps Lock switched while the terminal has the keyboard: the window hears it when it gets it back
            "move:600,400",
            "click",
            "key:caps_lock",
            "wait:1",
            "move:408,785",
            "click",
            "expect:wayland: locked 2",
            "key:caps_lock",
            "expect:wayland: locked 0",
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
    let steps = ["cmd:mount d0p1", "cmd:gui trace", "type:gui", "wait:2", "type:run musl.elf wayland hostile"];
    let mut steps = steps.to_vec();
    steps.extend(["expect:wayland hostile: client limit"]);
    let (done, out) = r.gui("hostile", Some(&udisk), &steps);
    let all = out.contains("wayland hostile: 12 of 12 refused")
        && out.contains("wayland hostile: pipe as pool true")
        && [
            "flood and a cut file true",
            "keymaps never taken true",
            "descriptors of one message true",
            "others still pass descriptors true",
            "one winner of a shared memory name true",
            "windows of many connections true",
            "reconnects true",
            "client limit true",
        ]
        .iter()
        .all(|line| out.contains(&format!("wayland hostile: {line}")))
        && out.contains("wayland: no room for a window");
    r.check("desktop: a hostile Wayland client is refused and the desktop goes on", done && all);
    unmodified(r);
}

/// Weston's client, LVGL's widgets and wl-clipboard, 32 and 64 bit, from `.scratch/wayland/out/wayland.img`.
fn unmodified(r: &mut R) {
    let image = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.scratch/wayland/out/wayland.img");
    let steps = [
        "cmd:mount d0p1 -w",
        "cmd:gui trace",
        "type:gui",
        "wait:2",
        "type:run 64/weston-simple-shm",
        "expect:gui: program window 1 opened",
        "wait:2",
        "shot:weston-simple-shm",
        "move:360,72",
        "click",
        "expect:gui: program window 1 closed",
        "wait:1",
        "type:run 32/lvgl-widgets",
        "expect:gui: program window 2 opened",
        "wait:4",
        "shot:lvgl-widgets",
        // its first program window of this place: the user name field, and two letters
        "move:270,542",
        "click",
        "expect:lvgl: clicked",
        "wait:1",
        "key:h",
        "wait:1",
        "key:y",
        "wait:1",
        "shot:lvgl-typed",
        "move:912,72",
        "click",
        "expect:lvgl: window closed",
        "wait:1",
        "type:run 32/wl-copy derpclip &",
        "wait:4",
        "type:run 64/wl-paste",
        "new:derpclip",
    ];
    let works = !image.is_file() || r.gui("programs", Some(&image), &steps).0;
    r.check("desktop: unmodified Weston, LVGL and wl-clipboard programs, 32 and 64 bit", works);
}
