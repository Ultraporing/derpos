//! USB hubs, hot plug and key repeat: a keyboard and a stick behind a hub, a mouse behind a second hub, a stick
//! plugged in while running, pulled out under its mounted volume and another one plugged into the same port.

use super::*;

/// The `e`s in the line of a held key.
fn repeats(text: &str) -> usize {
    text.split(|c: char| c != 'e').map(str::len).max().unwrap_or(0)
}

pub fn g_usb(r: &mut R) {
    let cold = r.new_disk("cold.img");
    let hot = r.new_disk("hot.img");
    let again = r.new_disk("again.img");
    let extra = sv![
        // keys reach the USB keyboard only
        "-machine",
        "i8042=off",
        "-device",
        "qemu-xhci,id=x",
        "-device",
        "usb-hub,bus=x.0,port=1",
        "-device",
        "usb-kbd,bus=x.0,port=1.1",
        "-drive",
        format!("format=raw,file={},if=none,id=s1", base(&cold)),
        "-device",
        "usb-storage,bus=x.0,port=1.2,drive=s1",
        "-device",
        "usb-hub,bus=x.0,port=1.4",
        "-device",
        "usb-mouse,bus=x.0,port=1.4.1",
        "-drive",
        format!("format=raw,file={},if=none,id=s2", base(&hot)),
        "-drive",
        format!("format=raw,file={},if=none,id=s3", base(&again)),
    ];
    let o = r.boot(
        extra,
        vec![
            "lsusb".into(),
            "lsblk".into(),
            // a held key on the keyboard behind the hub (the line it types is ended over the serial port)
            Step::M("sendkey e 1500".into()),
            Step::W(2.5),
            "".into(),
            Step::M("device_add usb-storage,bus=x.0,port=1.3,drive=s2,id=hot".into()),
            Step::W(4.0),
            "lsusb".into(),
            "lsblk".into(),
            "mount d1p1 -w".into(),
            "cat hello.txt".into(),
            "write new.txt written before the pull".into(),
            // pulled out under the mounted volume
            Step::M("device_del hot".into()),
            Step::W(3.0),
            "ls".into(),
            "lsblk".into(),
            "lsusb".into(),
            // another stick in the same port
            Step::M("device_add usb-storage,bus=x.0,port=1.3,drive=s3,id=again".into()),
            Step::W(4.0),
            "lsblk".into(),
            "mount d2p1".into(),
            "cat hello.txt".into(),
            "irq".into(),
        ],
    );
    let all = (0..15).map(|i| o[i].clone()).collect::<Vec<_>>();
    let ok = o[0].contains("port 5.1 ")
        && o[0].contains("[keyboard]")
        && o[0].contains("port 5.2 ")
        && o[0].contains("[usb-storage]")
        && o[0].contains("port 5.4.1 ")
        && o[0].contains("[mouse]");
    r.check("usb: keyboard, stick and a mouse behind two hubs are found", ok);
    r.check("usb: the stick behind the hub is a disk", o[1].contains("d0p1"));
    // 1.5 s at 500 ms delay and 30/s would be about 31; QEMU slows the whole guest down while a device sits behind
    // two hubs (the mouse here), so only "it repeats" is checked, not the rate
    let typed = repeats(&o[2]);
    r.check(&format!("usb: a held key repeats on the keyboard behind the hub ({typed} times)"), typed >= 8);
    r.check(
        "usb: a stick plugged in while running appears and mounts",
        o[3].contains("port 5.3 ") && o[4].contains("d1p1") && o[5].contains("mounted d1p1") && o[6].contains("Hello"),
    );
    r.check(
        "usb: a stick pulled out under its mounted volume unmounts it, the shell goes on",
        o[8].contains("removed, unmounted") && o[9].contains("d1  removed") && !o[10].contains("port 5.3 "),
    );
    r.check(
        "usb: another stick in the same port mounts",
        o[11].contains("d2p1") && o[12].contains("mounted d2p1") && o[13].contains("Hello"),
    );
    if !r.failures.is_empty() {
        r.say(format!("usb outputs: {all:?}"));
    }
}
