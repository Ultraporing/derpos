//! USB hubs, hot plug and key repeat: a keyboard and a stick behind a hub, a mouse behind a second hub, a stick
//! plugged in while running, pulled out under its mounted volume and another one plugged into the same port.

use super::*;

/// The `e`s in the line of a held key.
/// Plug-ins after the first two sticks: more than the 16 entries of the device table.
const CYCLES: usize = 18;

fn repeats(text: &str) -> usize {
    text.split(|c: char| c != 'e').map(str::len).max().unwrap_or(0)
}

pub fn g_usb(r: &mut R) {
    let cold = r.new_disk("cold.img");
    let hot = r.new_disk("hot.img");
    let again = r.new_disk("again.img");
    let cycle = r.new_disk("cycle.img");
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
    // one read-only drive per plug-in of the cycle test below (QEMU keeps a drive busy after its device was pulled)
    let mut extra = extra;
    for n in 0..CYCLES {
        extra.extend(sv!["-drive", format!("format=raw,file={},if=none,id=c{n},read-only=on", base(&cycle))]);
    }
    let mut steps: Vec<Step> = vec![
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
    ];
    // sticks plugged in and pulled out one after another: the table of devices has 16 entries, which must not run
    // out (an entry of a pulled stick is reused)
    for n in 0..CYCLES {
        let previous = if n == 0 { "again".to_string() } else { format!("cycle{}", n - 1) };
        steps.push(Step::M(format!("device_del {previous}")));
        steps.push(Step::W(1.5));
        steps.push(Step::M(format!("device_add usb-storage,bus=x.0,port=1.3,drive=c{n},id=cycle{n}")));
        steps.push(Step::W(2.0));
    }
    steps.push(Step::W(3.0));
    steps.push("lsusb".into());
    steps.push("lsblk".into());
    steps.push("mount d20p1".into());
    steps.push("cat hello.txt".into());
    let o = r.boot(extra, steps);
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
    let last = 16; // after the 15 commands above come lsusb, lsblk, mount and cat
    r.check(
        "usb: after 18 more plug and pull cycles the next stick still appears and mounts",
        o[last].contains("d20p1") && o[last + 1].contains("mounted d20p1") && o[last + 2].contains("Hello"),
    );
    if !r.failures.is_empty() {
        r.say(format!("usb outputs: {all:?}"));
    }
}
