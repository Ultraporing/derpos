//! mux: the terminal multiplexer (issue #55). Ctrl+B and the command keys are PS/2 keys (`sendkey`); lines are typed
//! over the serial port, which types into the focused pane of console 1's mux, whose output is mirrored there. Screen
//! dumps show that two panes are side by side, and that a pane's long output stays inside its own part of the screen.

use super::*;

/// The pixels of a screen dump QEMU wrote into the work directory.
fn dump(r: &R, name: &str) -> Option<(usize, usize, Vec<u8>)> {
    crate::driver::read_ppm(&fs::read(r.work.join(name)).ok()?)
}

/// The pixels of the columns `x0..x1` of all text rows but the status line.
fn region(d: &(usize, usize, Vec<u8>), x0: usize, x1: usize) -> Vec<u8> {
    let (w, h, px) = d;
    let mut out = Vec::new();
    for y in 0..h.saturating_sub(16) {
        out.extend_from_slice(&px[(y * w + x0) * 3..(y * w + x1.min(*w)) * 3]);
    }
    out
}

fn lit(pixels: &[u8]) -> usize {
    pixels.chunks(3).filter(|p| p.iter().any(|&b| b > 0x40)).count()
}

/// Ctrl+B and then the key `name`.
fn prefix(name: &str) -> Vec<Step> {
    vec![Step::M("sendkey ctrl-b".into()), Step::W(0.5), Step::M(format!("sendkey {name}")), Step::W(2.0)]
}

pub fn g_mux(r: &mut R) {
    let mut p = Plan::default();
    let mut s = steps!["kbd set us"];
    s.extend([Step::N(b"mux\r".to_vec()), Step::W(3.0)]);
    s.extend(steps!["echo left-side"]);
    s.extend(prefix("shift-5"));
    s.extend(steps!["echo right-side"]);
    s.extend([Step::M("screendump mux1.ppm".into()), Step::W(1.0)]);
    s.extend(prefix("left"));
    s.extend([Step::M("screendump mux2.ppm".into()), Step::W(1.0)]);
    s.extend(steps!["help", "tty"]);
    s.extend([Step::M("screendump mux3.ppm".into()), Step::W(1.0)]);
    let split = p.add(s);
    // a program in the left pane keeps running while the mux is detached
    let mut s = steps!["mount d0p1"];
    s.extend([Step::N(b"run demo.elf spin\r".to_vec()), Step::A("spinning", 30.0)]);
    s.extend(prefix("d"));
    s.extend([Step::U("mux detached", 10.0)]);
    s.extend(steps!["mux ls"]);
    s.extend([Step::N(b"mux attach\r".to_vec()), Step::W(3.0), Step::N(vec![3]), Step::A("exit code 130", 20.0)]);
    s.extend(steps!["echo after-stop"]);
    let detach = p.add(s);
    // close the left pane; a new window split one above the other
    let mut s = prefix("x");
    s.extend(prefix("c"));
    s.extend(prefix("minus"));
    s.extend(prefix("d"));
    s.extend(steps!["mux ls"]);
    let close = p.add(s);
    // `exit` in every pane ends the mux
    let mut s = vec![Step::N(b"mux attach\r".to_vec()), Step::W(3.0)];
    for _ in 0..3 {
        s.extend([Step::N(b"exit\r".to_vec()), Step::W(2.0)]);
    }
    s.extend([Step::U("[mux ended]", 10.0)]);
    s.extend(steps!["mux ls", "mux attach"]);
    let end = p.add(s);
    // Ctrl+B x on the last pane: its late end message must not touch the next mux
    let mut s = vec![Step::N(b"mux\r".to_vec()), Step::W(3.0)];
    s.extend(prefix("x"));
    s.extend([Step::U("[mux ended]", 10.0), Step::W(2.0), Step::N(b"mux\r".to_vec()), Step::W(3.0)]);
    s.extend(steps!["echo again"]);
    s.extend(prefix("d"));
    s.extend(steps!["mux ls"]);
    s.extend([Step::N(b"mux attach\r".to_vec()), Step::W(3.0), Step::N(b"exit\r".to_vec())]);
    s.extend([Step::U("[mux ended]", 10.0)]);
    s.extend(steps!["echo host"]);
    let reuse = p.add(s);
    let all = r.boot(r.u(), p.steps);

    let o = all.seg(split);
    let (a, b, c) = (dump(r, "mux1.ppm"), dump(r, "mux2.ppm"), dump(r, "mux3.ppm"));
    let side = match (&a, &b, &c) {
        (Some(a), Some(b), Some(c)) if a.0 == b.0 && b.0 == c.0 => {
            let cols = a.0 / 8;
            let left = (cols - 1) / 2 * 8;
            let right = left + 8;
            Some((
                region(a, 0, left),
                region(a, right, a.0),
                (region(b, right, b.0) == region(c, right, c.0), region(b, 0, left) != region(c, 0, left)),
            ))
        }
        _ => None,
    };
    r.check(
        "two panes side by side show their own output",
        o[1].contains("left-side")
            && o[2].contains("right-side")
            && side.as_ref().is_some_and(|(l, rt, _)| l != rt && lit(l) > 0 && lit(rt) > 0),
    );
    r.check(
        "Ctrl+B Left moves the focus: the next line runs in the left pane",
        o[4].contains("a mux pane of console 1") && side.as_ref().is_some_and(|s| s.2.1),
    );
    r.check("a pane's long output does not spill into the other pane", side.as_ref().is_some_and(|s| s.2.0));
    let o = all.seg(detach);
    r.check(
        "detach keeps the running program, attach shows it again (Ctrl+C reaches it)",
        o[1].contains("mux detached") && o[1].contains("program running") && o[2].contains("exit code 130"),
    );
    let o = all.seg(close);
    r.check("Ctrl+B x closes a pane: one window with a single pane left", o[0].contains("2 window(s)"));
    r.check(
        "Ctrl+B c opens a window and Ctrl+B - splits it one above the other",
        o[0].matches("160x24").count() == 2 && o[0].matches("160x49").count() == 1,
    );
    let o = all.seg(end);
    r.check(
        "exit in the last pane ends the mux",
        o[0].contains("no mux runs") && o[1].contains("no mux on this console"),
    );
    let o = all.seg(reuse);
    r.check(
        "a pane closed with Ctrl+B x does not end the next mux",
        o[0].contains("again") && o[1].matches(" at the prompt").count() == 1 && o[2].contains("[mux ended]"),
    );
}
