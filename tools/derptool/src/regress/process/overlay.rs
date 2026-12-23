//! The write overlay of an installed Windows (#238). The first partition of the stick looks like a Windows and is
//! mounted read-only, the second one (DerpFS) holds the store at a mount point.

use super::*;

pub(super) fn overlay_steps() -> Vec<Step> {
    steps![
        "mount d0p1 -w",
        "mkdir Windows",
        "mkdir Windows/System32",
        "mkdir Windows/System32/config",
        "write Windows/System32/ntoskrnl.exe x",
        "write Windows/System32/config/SYSTEM x",
        "mkdir Users",
        "mkdir Users/Anna",
        "mkdir APP",
        "mkdir APP2",
        "cp winstd.exe APP/winstd.exe",
        "cp winstd.exe APP2/other.exe",
        "write KEEP.TXT keep",
        "write APP/ORIG.TXT original",
        "mount d0p2 -w",
        "mkdir winoverlay",
        "mount d0p1",
        "mount d0p2 /mnt/o -w",
        "lsos",
        "run APP/winstd.exe overlay first",
        "run APP/winstd.exe overlay again",
        "run APP2/other.exe overlay other",
        "run demo.elf copy hello.txt /mnt/o/winoverlay/x.txt",
        "ls /mnt/o/winoverlay",
        "cat KEEP.TXT",
        "cat APP/ORIG.TXT",
        "ls",
        "ls APP",
        "umount d0p2",
        "run APP/winstd.exe overlay none",
        "mount d0p2 /mnt/o -w",
        "run APP/winstd.exe overlay again",
        "run APP/winstd.exe overlay plant",
        "run APP2/other.exe overlay other",
        "write /mnt/o/winoverlay/limit 8",
        "run APP/winstd.exe overlay fill",
        "rm /mnt/o/winoverlay/limit",
        "umount d0p2",
        "mount d0p1 -w",
        "rm -r Windows",
        "rm -r Users",
        "rm -r APP",
        "rm -r APP2",
        "rm KEEP.TXT",
        "lsos",
    ]
}

pub(super) fn overlay_checks(r: &mut R, o: &Outs) {
    const FIRST: usize = 19;
    let written = [
        "save: ok",
        "append: ok onetwo",
        "patch: ok ORiginal",
        "rename: ok",
        "outside: ok new",
        "system: ok",
        "delete: ok -",
        "folder: ok",
        "inside: ok",
        "not empty: true",
        "list: new.txt / data,moved.txt,orig.txt",
        "overlay: done",
    ];
    let took = written.iter().all(|line| o[FIRST].contains(line));
    let again = |out: &str| {
        out.contains("again shared: onetwo ORiginal")
            && out.contains("again own: new -")
            && out.contains("again list: new.txt / data,moved.txt,orig.txt")
    };
    let other = &o[FIRST + 2];
    // what the first program wrote in the shared places is there, what it wrote elsewhere is not
    let kept = again(&o[FIRST + 1])
        && again(&o[FIRST + 12])
        && other.contains("other shared: onetwo ORiginal")
        && other.contains("other own: - keep")
        && other.contains("other list: keep.txt / data,moved.txt,orig.txt");
    let closed = o[FIRST + 3].contains("copy failed") && !o[FIRST + 4].contains("x.txt");
    let untouched = o[FIRST + 5].contains("keep")
        && o[FIRST + 6].contains("original")
        && !o[FIRST + 7].contains("NEW.TXT")
        && !o[FIRST + 8].contains("MOVED")
        && !o[FIRST + 8].contains("SAVE")
        && !o[FIRST + 8].contains("DATA")
        && o[FIRST + 10].contains("none: error");
    // what a program ran out of the overlay wrote is not there for the program whose folder it claimed
    let planted = ["plant: ok", "planted writes: ok", "planted ran: true"].iter().all(|w| o[FIRST + 13].contains(w))
        && o[FIRST + 14].contains("other evil: -");
    let all = [(took, "writes"), (kept, "persistence"), (closed && untouched, "volume"), (planted, "planting")];
    let limited =
        ["fill: partly true", "grow refused: true", "overlay: done"].iter().all(|w| o[FIRST + 16].contains(w));
    let all = all.into_iter().chain([(limited, "limit")]);
    for (ok, what) in all {
        if !ok {
            println!("write overlay, {what}:");
            (FIRST..FIRST + 17).for_each(|at| println!("----\n{}", o[at]));
        }
    }
    r.check("Windows program: the write overlay takes what may not be written to an installed Windows", took);
    r.check("Windows program: the write overlay persists and keeps a program's own places to itself", kept);
    r.check("Windows program: a program run from the write overlay gets no rights of another one", planted);
    r.check("Windows program: the write overlay store has a size limit", limited);
    r.check(
        "Windows program: the Windows volume stays as it was, the overlay store is closed to programs",
        closed && untouched,
    );
}
