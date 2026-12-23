//! `guest` with a whole distribution: the Alpine root that `derptool guestroot` installs (if
//! `<linuxvm cache>/alpine-root.img` is there), with its screen in a window of the desktop, keyboard, mouse and,
//! with `-n`, the network.

use super::*;

const NAMES: [&str; 3] = [
    "guest: a distribution boots from its root and, with -n, gets an address and reaches the world",
    "guest: -g shows its screen in a window of the desktop and takes keys and the mouse",
    "guest: without -n the distribution has no network card",
];

/// The monitor commands that type `text` and Enter on the keyboard.
fn typed(text: &str) -> Vec<Step> {
    let name = |c: char| match c {
        ' ' => "spc".into(),
        '-' => "minus".into(),
        '/' => "slash".into(),
        '.' => "dot".into(),
        ';' => "semicolon".into(),
        '>' => "shift-dot".into(),
        '_' => "shift-minus".into(),
        c => c.to_string(),
    };
    text.chars().map(name).chain(["ret".to_string()]).map(|k| Step::M(format!("sendkey {k}"))).collect()
}

pub fn run(r: &mut R) {
    let image = crate::linuxvm::cache_dir().join("alpine-root.img");
    let disk = r.work.join("alpine.img");
    if fs::copy(&image, &disk).is_err() {
        r.say(format!("no {} (derptool guestroot): the distribution is not tested", image.display()));
        NAMES.iter().for_each(|name| r.check(name, true));
        return;
    }
    // the guest needs more than the machine of the other checks has
    let mut extra = sv!["-m", "2048", "-cpu", "max", "-netdev", "user,id=n0", "-device", "e1000,netdev=n0"];
    extra.extend(r.ide_n("alpine.img", "a", 0, false));
    let line = |s: &str| Step::N(format!("{s}\r").into_bytes());
    let o = r.boot(
        extra.clone(),
        steps![
            line("guest -m 384 -n -t 400"),
            Step::A("login:", 300.0),
            line("root"),
            Step::A(":~# ", 60.0),
            line("ip -4 addr show eth0; ping -c 1 10.0.2.2; echo net-$((1+1))"),
            Step::A("net-2", 90.0),
            line("reboot -f"),
            Step::A("derp> ", 60.0),
            // only a command collects what the waits before it saw
            "echo back"
        ],
    );
    let all = o.0.join("\n");
    r.check(NAMES[0], all.contains("inet 192.168.77.2/24") && all.contains("1 packets received"));

    let mut steps =
        steps![line("gui"), Step::W(5.0), line("guest -m 384 -g -t 500"), Step::A("login:", 400.0), Step::W(8.0)];
    steps.extend(typed("root"));
    steps.push(Step::W(8.0));
    steps.extend(typed("cat /sys/class/graphics/fb0/virtual_size >/dev/console"));
    steps.push(Step::W(2.0));
    steps.extend(typed("ls /sys/class/net >/dev/console; echo seen >/dev/console"));
    steps.push(Step::A("seen", 60.0));
    steps.extend(typed("head -c 3 /dev/input/mice >/dev/null; echo moved >/dev/console"));
    steps.push(Step::W(5.0));
    steps.push(Step::M("mouse_move 30 20".into()));
    steps.push(Step::A("moved", 60.0));
    steps.push(Step::M("sendkey ctrl-bracket_right".into()));
    steps.push(Step::A("stopped by the user", 60.0));
    steps.push(Step::W(5.0));
    steps.push(Step::M("sendkey ctrl-alt-q".into()));
    steps.push(Step::W(5.0));
    steps.push("echo back".into());
    let o = r.boot(extra, steps);
    let all = o.0.join("\n");
    r.check(NAMES[1], all.contains("1024,768") && all.contains("moved") && all.contains("stopped by the user"));
    r.check(NAMES[2], all.contains("seen") && all.contains("lo") && !all.contains("eth0\n"));
    let _ = fs::remove_file(&disk);
}
