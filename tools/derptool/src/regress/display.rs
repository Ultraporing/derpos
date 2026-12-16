//! display-virtio: the virtio-gpu driver. The desktop renders through it (QEMU's screendump shows the device's
//! picture), the mode changes at run time, the firmware has no framebuffer at all (virtio-gpu-pci) and still the
//! screen works. The standard VGA card changes its size too, and a card without a driver keeps the firmware's
//! framebuffer.

use super::*;

const DESKTOP: &str = "2A5A7A";

pub fn g_display_virtio(r: &mut R) {
    // virtio-vga: the firmware's framebuffer first, then the driver takes over
    let (ok, out) = r.gui_with(
        "vga",
        None,
        &["--gpu", "virtio-vga"],
        &[
            "cmd:display",
            "type:gui",
            "wait:4",
            &format!("screen:desktop:1280x800:{DESKTOP}"),
            "type:display mode 1024x768",
            "wait:3",
            &format!("screen:smaller:1024x768:{DESKTOP}"),
            "key:ctrl-alt-q",
            "wait:2",
            "cmd:display",
            "screen:text:1024x768:000000",
            "cmd:irq",
            // the last step's output can be cut off when the session ends: one more command after it
            "cmd:echo irq-done",
        ],
    );
    r.check("virtio-gpu: the driver takes the screen from the firmware", out.contains("display: virtio-gpu 1280x800"));
    let raised =
        out.lines().any(|l| l.contains("virtio-gpu:") && !l.contains(": 0 interrupts") && !l.contains("storm"));
    if !raised {
        let lines: Vec<&str> = out.lines().filter(|l| l.starts_with("vector") || l.contains("irq")).collect();
        println!("display-virtio: irq said {lines:?}");
    }
    r.check("virtio-gpu: answers raise its MSI-X interrupt", raised);
    r.check(
        "virtio-gpu: the desktop renders through it and changes to 1024x768 at run time",
        ok && out.contains("screen smaller: 1024x768") && out.contains("display: virtio-gpu 1024x768"),
    );
    r.check("virtio-gpu: text mode after the desktop keeps the new size", ok && out.contains("screen text: 1024x768"));
    // virtio-gpu-pci: the firmware draws only through its calls, there is no framebuffer to start with
    let (ok, out) = r.gui_with(
        "pci",
        None,
        &["--gpu", "virtio-gpu-pci"],
        &[
            "cmd:display",
            "type:gui trace",
            "wait:4",
            &format!("screen:desktop:1280x800:{DESKTOP}"),
            // Settings > Display: two sizes smaller (1280x720, 1024x768), Set now
            "key:meta_l",
            "key:down",
            "key:down",
            "key:down",
            "key:down",
            "key:ret",
            "expect:gui: settings opened",
            "move:200,146",
            "click",
            "expect:gui: settings page: display",
            "move:352,367",
            "click",
            "click",
            "move:596,367",
            "click",
            "expect:gui: display mode 1024x768",
            "wait:2",
            &format!("screen:settings:1024x768:{DESKTOP}"),
            // not kept: back to the size before after 15 s
            "wait:15",
            "expect:display: back to 1280x800",
            "wait:2",
            &format!("screen:reverted:1280x800:{DESKTOP}"),
            // again, and Keep resolution
            "move:596,367",
            "click",
            "expect:gui: display mode 1024x768 on trial",
            "wait:1",
            "move:409,401",
            "click",
            "expect:gui: display mode 1024x768 kept",
            "wait:17",
            "key:ctrl-alt-q",
            "wait:2",
            "cmd:display",
        ],
    );
    let kept = out.find("display mode 1024x768 kept").map_or("", |at| &out[at..]);
    r.check(
        "virtio-gpu: a size from Settings goes back after 15 s unless Keep resolution is clicked",
        ok && out.contains("screen reverted: 1280x800")
            && !kept.contains("display: back to")
            && kept.contains("display: virtio-gpu 1024x768"),
    );
    r.check(
        "virtio-gpu: starts without a firmware framebuffer (virtio-gpu-pci) and shows the desktop",
        out.contains("display: virtio-gpu 1280x800") && out.contains("screen desktop: 1280x800"),
    );
    r.check(
        "virtio-gpu: Settings > Display sets another size at once",
        ok && out.contains("gui: display mode 1024x768") && out.contains("screen settings: 1024x768"),
    );
    // two screens (max_outputs=2): both are listed; headless QEMU has only the first on
    let (ok, out) =
        r.gui_with("heads", None, &["--gpu", "virtio-gpu-pci,max_outputs=2"], &["cmd:display", "expect:monitors: 2"]);
    r.check("virtio-gpu: every screen of the device is listed (max_outputs=2)", ok && out.contains("1: 1280x800 main"));
    // the standard VGA card: the same size at first, then others at once; and bochs-display, the card without ports
    for (sub, extra) in [("std", &[][..]), ("bochs", &["--gpu", "bochs-display"][..])] {
        let (ok, out) = r.gui_with(
            sub,
            None,
            extra,
            &[
                "cmd:display",
                "type:gui",
                "wait:4",
                &format!("screen:desktop:1280x800:{DESKTOP}"),
                "type:display mode 1920x1080",
                "wait:3",
                &format!("screen:larger:1920x1080:{DESKTOP}"),
                "key:ctrl-alt-q",
                "wait:2",
                "cmd:display",
                "screen:text:1920x1080:000000",
                "cmd:echo done",
            ],
        );
        let name = if sub == "std" { "standard VGA" } else { "bochs-display" };
        r.check(
            &format!("{name}: the size changes at run time, on the desktop and in text mode"),
            ok && out.contains("display: standard VGA 1280x800")
                && out.contains("display: standard VGA 1920x1080")
                && out.contains("screen larger: 1920x1080")
                && out.contains("screen text: 1920x1080"),
        );
    }
    // a size from Settings on the standard VGA card is on trial as well
    let (ok, out) = r.gui_with(
        "stdtrial",
        None,
        &[],
        &[
            "type:gui trace",
            "wait:4",
            "key:meta_l",
            "key:down",
            "key:down",
            "key:down",
            "key:down",
            "key:ret",
            "expect:gui: settings opened",
            "move:200,146",
            "click",
            "expect:gui: settings page: display",
            "move:352,367",
            "click",
            "click",
            "move:596,367",
            "click",
            "expect:gui: display mode 1024x768",
            "wait:16",
            "expect:display: back to 1280x800",
            "wait:2",
            &format!("screen:reverted:1280x800:{DESKTOP}"),
        ],
    );
    r.check(
        "standard VGA: a size from Settings goes back after 15 s unless kept",
        ok && out.contains("screen reverted: 1280x800"),
    );
    // a card DerpOS has no driver for (ramfb): the firmware's framebuffer, and no mode change at run time
    let (ok, out) = r.gui_with(
        "gop",
        None,
        &["--gpu", "ramfb"],
        &[
            "cmd:display",
            "cmd:display mode 1024x768",
            "type:gui",
            "wait:4",
            &format!("screen:desktop:800x600:{DESKTOP}"),
            "key:ctrl-alt-q",
        ],
    );
    r.check(
        "virtio-gpu: without the device the firmware framebuffer is used and the mode stays",
        ok && out.contains("display: firmware framebuffer 800x600") && out.contains("only a display device"),
    );
}
