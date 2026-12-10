//! consoles: virtual text consoles (issue #54). The serial line belongs to console 1, so console 2 is typed on with
//! PS/2 keys (`sendkey`) and gives no serial output: what it did is checked through files it writes and through
//! screen dumps. Console 1 runs a program meanwhile, keeps its screen, its variables and its history.

use super::*;

/// The `sendkey` names of a line typed on the US layout, Enter at the end.
pub fn keys(text: &str) -> Vec<Step> {
    let mut steps: Vec<Step> = text
        .chars()
        .map(|c| {
            let name = match c {
                'a'..='z' | '0'..='9' => c.to_string(),
                'A'..='Z' => format!("shift-{}", c.to_ascii_lowercase()),
                ' ' => "spc".into(),
                '=' => "equal".into(),
                '$' => "shift-4".into(),
                '>' => "shift-dot".into(),
                '.' => "dot".into(),
                '-' => "minus".into(),
                '_' => "shift-minus".into(),
                '/' => "slash".into(),
                '[' => "bracket_left".into(),
                ']' => "bracket_right".into(),
                _ => panic!("no key for {c:?}"),
            };
            Step::M(format!("sendkey {name}"))
        })
        .collect();
    steps.push(Step::M("sendkey ret".into()));
    steps.push(Step::W(1.0));
    steps
}

/// The pixels of a screen dump QEMU wrote into the work directory.
fn dump(r: &R, name: &str) -> Option<(usize, usize, Vec<u8>)> {
    crate::driver::read_ppm(&fs::read(r.work.join(name)).ok()?)
}

pub fn g_consoles(r: &mut R) {
    let disk = r.new_disk("vt.img");
    let mut p = Plan::default();
    let setup = p.add(steps!["kbd set us", "set CV=one", "echo vt1-last", "mount d0p1"]);
    // console 1 runs a program; console 2 starts, mounts the first partition of the second disk and writes its variable
    let mut first = vec![
        Step::N(b"run demo.elf spin\r".to_vec()),
        Step::A("spinning", 30.0),
        Step::W(1.0),
        Step::M("screendump vt1a.ppm".into()),
        Step::W(1.0),
        Step::M("sendkey alt-f2".into()),
        Step::W(2.0),
        Step::M("screendump vt2.ppm".into()),
        Step::W(1.0),
    ];
    first.extend(keys("mount d1p1 -w"));
    first.push(Step::W(2.0));
    first.extend(keys("set CV=two"));
    first.extend(keys("echo $CV > c2.txt"));
    first.push(Step::W(1.0));
    first.extend([
        Step::M("sendkey ctrl-alt-f1".into()),
        Step::W(2.0),
        Step::M("screendump vt1c.ppm".into()),
        Step::W(1.0),
        Step::N(vec![3]),
        Step::A("exit code 130", 20.0),
        Step::from("mount d1p1 -w"),
    ]);
    let round1 = p.add(first);
    let back = p.add(steps!["echo [$CV]", "tty", "echo vt1-last"]);
    // console 2 again: its variable is still there; then the history of console 1 must not have its line
    let mut second = vec![Step::M("sendkey alt-f2".into()), Step::W(2.0)];
    second.extend(keys("echo $CV > c2b.txt"));
    second.extend(keys("echo vt2-only"));
    second.extend(keys("umount"));
    second.extend([Step::M("sendkey alt-f1".into()), Step::W(2.0), Step::U("vt2-only", 2.0), Step::from(b"\x1b[A")]);
    let hist = p.add(second);
    let fin = p.add(steps!["mount d1p1", "cat c2.txt", "cat c2b.txt", "chvt 7", "who"]);
    let mut extra = r.u(); // d0: demo.elf, d1: an empty FAT32 disk
    extra.extend(r.ide_n(&s_(&disk), "d1", 2, false));
    let all = r.boot(extra, p.steps);

    let o = all.seg(setup);
    if !o[2].contains("vt1-last") {
        r.say(format!("consoles: setup failed: {:?}", o[2]));
    }
    let o = all.seg(round1);
    r.check("a program on console 1 keeps running while console 2 is used", o[0].contains("exit code 130"));
    r.check(
        "a volume mounted read-write on console 2 cannot be mounted on console 1",
        o[0].contains("another console") && !o[0].contains("mounted d1p1"),
    );
    let (a, b, c) = (dump(r, "vt1a.ppm"), dump(r, "vt2.ppm"), dump(r, "vt1c.ppm"));
    r.check("the screen of console 2 is its own", a.is_some() && b.is_some() && a != b);
    r.check("console 1's screen is unchanged after Alt+F2 and Ctrl+Alt+F1", a.is_some() && a == c);
    let o = all.seg(back);
    r.check("console 1 keeps its own variables", o[0].contains("[one]"));
    r.check(
        "tty lists console 1 on the screen and console 2",
        o[1].contains("tty1  on screen") && o[1].contains("tty2"),
    );
    let o = all.seg(hist);
    r.check(
        "console 1's history is its own and console 2's output stays off the serial line",
        o[0].matches("vt1-last").count() >= 2 && !o[0].contains("vt2-only"),
    );
    let o = all.seg(fin);
    r.check("console 2 ran its commands (a file written there)", o[1].contains("two"));
    r.check("console 2 keeps its variables between switches", o[2].contains("two"));
    r.check("chvt refuses a console that does not exist", o[3].contains("usage: chvt"));
}
