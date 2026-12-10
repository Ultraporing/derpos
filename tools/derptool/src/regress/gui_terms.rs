//! gui-terminals: every desktop terminal window has its own screen and shell (issue #24, docs/terminals.md).
//! Lines go over the serial port to the terminal window on top; the taskbar buttons and the start menu are clicked.

use super::*;

/// Start menu, "New terminal".
const NEW_TERMINAL: [&str; 5] = ["move:40,785", "click", "wait:1", "move:60,603", "click"];

/// The position of `needle` in `out`, or `usize::MAX`.
fn at(out: &str, needle: &str) -> usize {
    out.find(needle).unwrap_or(usize::MAX)
}

pub fn g_gui_terminals(r: &mut R) {
    let udisk = r.udisk.clone();
    // two terminals run long built-ins at the same time, each with its own variables; Ctrl+C reaches only the
    // program of the terminal it was typed in
    let mut steps = vec!["cmd:mount d0p1", "type:gui trace", "wait:3", "expect:gui: terminal 1 opened"];
    steps.extend(["type:set TV=one", "type:sleep 20", "type:echo t1-woke-[$TV]"]);
    steps.extend(NEW_TERMINAL);
    steps.extend(["wait:2", "expect:gui: terminal 2 opened"]);
    steps.extend(["type:echo t2-[$TV]-fast", "expect:t2-[]-fast", "type:sleep 3", "type:echo t2-woke[$TV]"]);
    steps.extend(["expect:t2-woke[]", "expect:t1-woke-[one]"]);
    steps.extend(["type:run demo.elf spin", "expect:spinning", "move:140,785", "click", "wait:1"]);
    steps.extend(["type:run demo.elf spin", "wait:2", "key:ctrl-c", "wait:2", "type:echo mark-a[$TV]"]);
    steps.extend(["expect:mark-a[one]", "move:280,785", "click", "wait:1", "key:ctrl-c", "wait:2"]);
    steps.extend(["type:echo mark-b[$TV]", "expect:mark-b[]"]);
    let (ok, out) = r.gui("gui", Some(&udisk), &steps);
    let (fast, t2_woke, t1_woke) = (at(&out, "t2-[]-fast"), at(&out, "t2-woke[]"), at(&out, "t1-woke-[one]"));
    r.check(
        "desktop terminals: built-ins run side by side, each terminal has its own variables",
        ok && fast < t2_woke && t2_woke < t1_woke && t1_woke != usize::MAX,
    );
    let (mark_a, mark_b) = (at(&out, "mark-a[one]"), at(&out, "mark-b[]"));
    let stops = |end: usize| out[..end.min(out.len())].matches("exit code 130").count();
    r.check(
        "desktop terminals: Ctrl+C stops the program of its own terminal only",
        ok && stops(mark_a) == 1 && stops(mark_b) == 2,
    );
    if !ok {
        r.say(last_chars(&out, 1500).to_string());
    }

    // a volume mounted read-write in one terminal is refused in another; closing a terminal lets it go and frees
    // its screen: more terminals than there are screens open and end one after the other
    let mut steps = vec!["type:gui trace", "wait:3", "expect:gui: terminal 1 opened", "type:mount d0p1 -w"];
    steps.extend(["expect:read-write"]);
    steps.extend(NEW_TERMINAL);
    steps.extend(["wait:2", "type:mount d0p1 -w", "expect:mounted on another console", "type:mount d0p1"]);
    steps.extend(["expect:mounted read-write on another console", "type:exit", "wait:1"]);
    steps.extend(["expect:gui: terminal 2 ended", "move:647,53", "click", "wait:2", "expect:gui: terminal 1 closed"]);
    for round in 0..14 {
        steps.extend(NEW_TERMINAL);
        steps.push("wait:2");
        if round == 0 {
            steps.extend(["type:mount d0p1 -w", "wait:2"]);
        }
        steps.extend(["type:exit", "wait:1"]);
    }
    for _ in 0..7 {
        steps.extend(NEW_TERMINAL);
        steps.push("wait:1");
    }
    steps.push("expect:gui: terminal refused: all windows open");
    let (ok, out) = r.gui("gui", Some(&udisk), &steps);
    // the second read-write mount comes after the first terminal was closed: closing let the volume go
    let rw = out.matches("mounted d0p1 (FAT32) read-write").count();
    r.check("desktop terminals: a volume mounted read-write in one terminal is refused in another", ok);
    r.check("desktop terminals: closing a terminal lets its volume go", ok && rw >= 2);
    let opened = out.matches("gui: terminal 1 opened").count();
    let ended = out.matches("gui: terminal 1 ended").count();
    r.check(
        "desktop terminals: closing a terminal frees its screen (14 opened and ended one after the other)",
        ok && opened >= 15 && ended >= 14 && !out.contains("terminal refused: every screen"),
    );
    if !ok {
        r.say(last_chars(&out, 1500).to_string());
    }
    shared_volume(r);
}

/// A volume mounted read-write on the console before `gui` is shared by the explorer and every terminal: the same
/// driver and cache, read-write in each (the CI step "DerpOS runs the same programs" needs it).
fn shared_volume(r: &mut R) {
    let udisk = r.udisk.clone();
    let mut steps = vec!["cmd:mount d0p1 -w", "type:gui trace", "wait:3", "expect:gui: terminal 1 opened"];
    steps.extend(["type:write Shared_note.txt alpha", "wait:1"]);
    steps.extend(NEW_TERMINAL);
    steps.extend(["wait:2", "expect:gui: terminal 2 opened", "type:set Q=two", "type:mkdir Folder_$Q"]);
    steps.extend(["type:write -a Shared_note.txt -beta", "type:cat Shared_note.txt", "expect:alpha-beta"]);
    steps.extend(["type:run winstd.exe size Shared_note.txt", "expect: is 10 bytes"]);
    // back in terminal 1: it sees what terminal 2 wrote and writes too
    steps.extend(["move:140,785", "click", "wait:1", "type:write -a Shared_note.txt -gamma"]);
    steps.extend(["type:cat Shared_note.txt", "expect:alpha-beta-gamma"]);
    // the explorer lists the folder terminal 2 made; the console has everything after the desktop ends
    steps.extend(["move:740,150", "click", "wait:1", "expect:Folder_two", "key:ctrl-alt-q", "wait:2"]);
    steps.extend(["cmd:run winstd.exe size Shared_note.txt", "expect: is 16 bytes", "cmd:umount"]);
    let (ok, out) = r.gui("gui", Some(&udisk), &steps);
    let refused = out.contains("is not mounted here") || out.contains("nothing mounted");
    r.check(
        "desktop terminals: a volume mounted read-write before gui is read-write in two terminals",
        ok && !refused && out.contains("alpha-beta-gamma"),
    );
    r.check(
        "desktop terminals: the explorer and the console see what the terminals wrote to the shared volume",
        ok && out.contains("explorer dir /:") && out.contains(" is 16 bytes"),
    );
    if !ok {
        r.say(last_chars(&out, 1500).to_string());
    }
}
