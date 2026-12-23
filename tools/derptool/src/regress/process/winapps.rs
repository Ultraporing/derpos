//! Windows programs that use what small tools use: snapshots, job objects, tokens, fibers, registry writes and a
//! runtime from WinSxS. It formats the second partition of the stick, so it runs after everything else.

use super::*;

const SXS: &str = "Windows/WinSxS/amd64_microsoft.vc90.crt_1fc8b3b9a1e18e3b_9.0";

pub(super) fn apps_steps() -> Vec<Step> {
    let (new, old) = (format!("{SXS}.30729.9635_none_1"), format!("{SXS}.21022.8_none_2"));
    let mut lines: Vec<String> = [
        "mount d0p1 -w",
        "run winstd.exe tools winstd.exe",
        "run winstd.exe fibers",
        "run winstd.exe regwrite winstd.exe",
        "run winstd.exe reg \"Sub One\" \"\"",
        "mkfs d0p2 --force",
        "mount d0p2 -w",
        "mount d0p1 /mnt/s",
        "mkdir Windows",
        "mkdir Windows/WinSxS",
    ]
    .map(String::from)
    .to_vec();
    lines.extend([
        format!("mkdir {new}"),
        format!("mkdir {old}"),
        format!("cp /mnt/s/testdll.dll {new}/msvcr90.dll"),
        format!("write {old}/msvcr90.dll old"),
    ]);
    let rest = [
        "cp /mnt/s/winstd.exe sxs.exe",
        "cp /mnt/s/testdll.dll testdll.dll",
        "cp /mnt/s/testdll.dll other.dll",
        "run sxs.exe sxs",
        "cp /mnt/s/zsxs.man sxs.exe.manifest",
        "run sxs.exe sxs",
        "umount /mnt/s",
        "mount d0p1",
    ];
    lines.extend(rest.map(String::from));
    lines.into_iter().map(Step::from).collect()
}

pub(super) fn apps_checks(r: &mut R, o: &Outs) {
    // tools.txt and fibers.txt are what the same program printed on Windows (the token lines: as an ordinary user)
    let same = [
        (1, include_str!("../windows/tools.txt"), "Windows program: snapshots, job objects and tokens"),
        (2, include_str!("../windows/fibers.txt"), "Windows program: fibers behave as on Windows"),
        (3, include_str!("../windows/regwrite.txt"), "Windows program: registry writes are kept for the run only"),
    ];
    for (at, expected, check) in same {
        let ok = expected.lines().all(|line| o[at].contains(line));
        if !ok {
            println!("{check}:\n{}", o[at]);
        }
        r.check(check, ok);
    }
    r.check("Windows program: the hive is unchanged after registry writes", o[4].contains("Greeting=\"Hello"));
    let without = !o[17].contains("sxs: add 42");
    let with = o[19].contains("sxs: add 42") && o[19].contains("WinSxS");
    if !without || !with {
        println!("sxs:\n{}\n{}", o[17], o[19]);
    }
    r.check("Windows program: a runtime DLL named by the manifest comes from WinSxS", without && with);
}
