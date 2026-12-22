//! What a Windows program may write on the volume of an installed Windows (#77). The last steps of the stick's boot:
//! they make the volume look like a Windows with one user, and take that away again.

use super::*;

pub(super) fn writes_steps() -> Vec<Step> {
    steps![
        "mount d0p1 -w",
        "mkdir Windows",
        "mkdir Windows/System32",
        "mkdir Windows/System32/config",
        "mkdir Windows/Temp",
        "write Windows/System32/ntoskrnl.exe x",
        "write Windows/System32/config/SYSTEM x",
        "mkdir Users",
        "mkdir Users/Anna",
        "mkdir APP",
        "cp winstd.exe APP/winstd.exe",
        "write KEEP.TXT keep",
        "lsos",
        "run APP/winstd.exe writes",
        "cat KEEP.TXT",
        "rm -r Windows",
        "rm -r Users",
        "rm -r APP",
        "rm KEEP.TXT",
        "lsos",
    ]
}

pub(super) fn writes_checks(r: &mut R, o: &Outs) {
    const PROGRAM: usize = 13;
    let allowed = ["own folder: ok", "profile: ok", "temp: ok", "folder inside: ok", "writes: done"];
    let refused = [
        "root: error 5",
        "system: error 5",
        "another user: error 5",
        "dot dot: error 5",
        "hive: error 5",
        "open: error 5",
        "remove: error 5",
        "rename out: error 5",
        "rename in: error 5",
        "copy out: error 5",
        "folder: error 5",
    ];
    let ok = allowed.iter().all(|line| o[PROGRAM].contains(line));
    let no = refused.iter().all(|line| o[PROGRAM].contains(line))
        && o[PROGRAM].contains("a Windows program writes only in its folder")
        && o[PROGRAM + 1].contains("keep");
    if !ok || !no {
        println!("writes of a Windows program:\n{}", o[PROGRAM]);
    }
    r.check("Windows program: writes in its folder, the profile and temp of an installed Windows", ok);
    r.check("Windows program: writes elsewhere on an installed Windows are refused and said", no);
}
