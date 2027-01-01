//! Linux programs' windows on the desktop (`kernel/src/process/wayland/`): the raw protocol client of the std test
//! program, what a hostile client gets, and unmodified programs (`derptool wayland` and `derptool mesa` build them;
//! without their disks the checks of those are not run).

use super::*;
use std::path::Path;

/// The client's window is the first program window: its content starts at (122, 84).
pub fn g_gui_wayland(r: &mut R) {
    let udisk = r.udisk.clone();
    let (ok, out) = r.gui(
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
            // a grab without a fresh input serial is refused
            "key:g",
            "expect:wayland: popup done",
            // a popup that gets a subsurface after its picture keeps both
            "key:p",
            "expect:wayland: popup composed",
            "wait:1",
            "screen:wayland-popup-parts:1280x800:FF00FF:2000",
            // the source goes: the clipboard keeps the text
            "expect:wayland: kept 'copied as text/plain",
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
            // the clipboard is one with that of Windows programs and of the terminal
            "type:run winstd.exe clipboard get",
            "expect:clipboard: got 'copied as text/plain",
            "expect:clipboard: same memory true",
            "type:run winstd.exe clipboard set derpwindows",
            "expect:clipboard: set true",
            "wait:1",
            "key:shift-insert",
            "key:ret",
            "new:derpwindows",
            // a paste longer than a queue of keys arrives from its start
            "type:run winstd.exe clipboard long",
            "expect:clipboard: set true",
            "wait:1",
            "key:shift-insert",
            "new:echo headmark",
            "expect:> echo tailmark",
            "wait:1",
            // nothing is pasted past the start menu into the terminal under it
            // (pasted, the word would spoil the command typed next)
            "type:run winstd.exe clipboard set pasteword",
            "expect:clipboard: set true",
            "wait:1",
            "move:47,785",
            "click",
            "wait:1",
            "key:shift-insert",
            "wait:1",
            "key:esc",
            "wait:1",
            "type:echo un\"\"pasted",
            "new:unpasted",
            // Ctrl+C to a program drops what is still to be pasted into it: the shell gets none of it
            "type:run winstd.exe clipboard long",
            "expect:clipboard: set true",
            "type:echo sleep\"\"mark",
            "new:sleepmark",
            "type:run musl.elf sleep 30",
            "wait:3",
            "key:shift-insert",
            "wait:2",
            "key:ctrl-c",
            "wait:3",
            "type:echo after\"\"break",
            "new:afterbreak",
        ],
    );
    let flushed = out.split("sleepmark").last().is_some_and(|after| !after.contains("echo tailmark"));
    r.check("desktop: a Wayland client's window gets keys, pointer, clipboard and a new size", ok && flushed);
    let steps = ["cmd:mount d0p1", "cmd:gui trace", "type:gui", "wait:2", "type:run musl.elf wayland hostile"];
    let mut steps = steps.to_vec();
    steps.extend(["expect:wayland hostile: client limit"]);
    let (done, out) = r.gui("hostile", Some(&udisk), &steps);
    let all = out.contains("wayland hostile: 21 of 21 refused")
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
    mesa(r);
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
        // a popup menu over the window's edge, dismissed by a click elsewhere
        "type:run 64/weston-stacking",
        "expect:gui: program window 3 opened",
        "wait:3",
        "move:300,250",
        "rclick",
        "expect:wayland: popup placed",
        "wait:2",
        "shot:weston-popup",
        "move:900,600",
        "click",
        "expect:wayland: popup dismissed",
        "move:347,73",
        "click",
        "expect:gui: program window 3 closed",
        "wait:1",
        // a flower dragged to another place
        "type:run 32/weston-dnd",
        "expect:gui: program window 4 opened",
        "wait:3",
        "move:256,160",
        "wait:1",
        "down",
        "wait:1",
        "move:280,220",
        "move:300,270",
        "wait:1",
        "shot:weston-dnd",
        "up",
        "expect:wayland: dropped",
        "expect:wayland: drag finished",
        "move:459,73",
        "click",
        "expect:gui: program window 4 closed",
        "wait:1",
        // pasted once from wl-copy, which ends; then from the clipboard
        "type:run 32/wl-copy -o derpclip &",
        "wait:4",
        "type:run 64/wl-paste",
        "new:derpclip",
        "wait:3",
        "type:run 64/wl-paste",
        "new:derpclip",
    ];
    let works = !image.is_file() || r.gui("programs", Some(&image), &steps).0;
    r.check("desktop: unmodified Weston (popup, drag and drop), LVGL and wl-clipboard programs, 32 and 64 bit", works);
}

/// OpenGL ES (llvmpipe) and Vulkan (lavapipe) windows of `derptool mesa`'s disk: Weston's and SDL's programs.
fn mesa(r: &mut R) {
    let image = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.scratch/mesa/out/mesa.img");
    let steps = [
        "cmd:mount d0p1 -w",
        "cmd:gui trace",
        "type:gui",
        "wait:2",
        "type:run /bin/weston-simple-egl",
        "expect:gui: program window 1 opened",
        "expect:frames in 5 seconds",
        "move:361,73",
        "click",
        "expect:gui: program window 1 closed",
        "wait:1",
        // three subsurfaces, one of them drawn with OpenGL
        "type:run /bin/weston-subsurfaces",
        "expect:gui: program window 2 opened",
        "wait:5",
        "screen:weston-subsurfaces:1280x800:00A300:20000",
        "screen:weston-subsurfaces-red:1280x800:A32000:5000",
        "move:447,73",
        "click",
        "expect:gui: program window 2 closed",
        "wait:1",
        "type:run /bin/testvulkan",
        "expect:gui: program window 3 opened",
        "wait:3",
        "move:751,73",
        "click",
        "expect:gui: program window 3 closed",
    ];
    let machine = ["--smp", "4", "--mem", "3072"];
    let works = !image.is_file() || r.gui_with("mesa", Some(&image), &machine, &steps).0;
    r.check("desktop: OpenGL ES and Vulkan programs with windows, and subsurfaces (Weston, SDL)", works);
}
