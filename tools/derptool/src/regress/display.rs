//! display-virtio: the virtio-gpu driver. The desktop renders through it (QEMU's screendump shows the device's
//! picture), the mode changes at run time, the firmware has no framebuffer at all (virtio-gpu-pci) and still the
//! screen works, and without the device the firmware's framebuffer stays.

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
        ],
    );
    r.check("virtio-gpu: the driver takes the screen from the firmware", out.contains("display: virtio-gpu 1280x800"));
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
            "key:ctrl-alt-q",
        ],
    );
    r.check(
        "virtio-gpu: starts without a firmware framebuffer (virtio-gpu-pci) and shows the desktop",
        out.contains("display: virtio-gpu 1280x800") && out.contains("screen desktop: 1280x800"),
    );
    r.check(
        "virtio-gpu: Settings > Display sets another size at once",
        ok && out.contains("gui: display mode 1024x768") && out.contains("screen settings: 1024x768"),
    );
    // no device: the firmware's framebuffer, and no mode change at run time
    let (ok, out) = r.gui(
        "gop",
        None,
        &[
            "cmd:display",
            "cmd:display mode 1024x768",
            "type:gui",
            "wait:4",
            &format!("screen:desktop:1280x800:{DESKTOP}"),
            "key:ctrl-alt-q",
        ],
    );
    r.check(
        "virtio-gpu: without the device the firmware framebuffer is used and the mode stays",
        ok && out.contains("display: firmware framebuffer 1280x800") && out.contains("only a display device"),
    );
}
