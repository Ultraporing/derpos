//! DerpOS native programs (docs/sdk.md): the SDK's template program runs, a program without the mark or with a newer
//! ABI is refused, and `testreport` writes a report without paths.

use super::*;

pub fn g_native(r: &mut R) {
    let o = r.boot(
        r.u(),
        steps![
            "mount d0p1",
            "testreport DERPTEST.ELF",
            "mount d0p1 -w",
            "native DERPTEST.ELF one two",
            "native MUSL.ELF",
            "native NEWABI.ELF",
            "run NEWABI.ELF",
            "testreport /DERPTEST.ELF NEWABI.ELF MUSL.ELF -o report.txt",
            "cat report.txt",
            "mkdir tdir",
            "cp DERPTEST.ELF tdir/a.elf",
            "cp DEMO.ELF tdir/demo.elf",
            "testreport -o dir.txt tdir",
            "cat dir.txt"
        ],
    );
    let all = ["memory", "files", "threads", "sockets", "clock"];
    r.check(
        "native: the SDK's template program passes (memory, files, threads, sockets, clock) and gets its arguments",
        all.iter().all(|c| o[3].contains(&format!("ok   {c}"))) && o[3].contains("argument: two"),
    );
    r.check(
        "native: a program without the DerpOS mark or with a newer ABI is refused with its reason",
        o[4].contains("no DerpOS mark") && [&o[5], &o[6]].iter().all(|out| out.contains("needs a newer DerpOS")),
    );
    r.check(
        "native: a failed check is shown, and a report that cannot be written is said",
        o[1].contains("FAIL files") && o[1].contains("cannot write report.txt"),
    );
    let report = &o[8];
    r.check(
        "native: testreport writes versions, machine, results and refusals, but no paths",
        report.contains("DerpOS test report 1")
            && report.contains("native ABI 1")
            && report.contains("program DERPTEST.ELF: exit code 0")
            && report.contains("ok   sockets")
            && report.contains("program #2: not run: this program needs a newer DerpOS")
            && report.contains("program #3: not run: not a DerpOS program")
            && report.contains("summary: 5 passed, 0 failed, 2 programs broken, 0 results dropped, 0 omissions")
            && !report.lines().filter(|l| !l.contains("cat report.txt") && !l.contains('`')).any(|l| l.contains('/')),
    );
    r.check(
        "native: testreport runs the DerpOS programs of a folder",
        o[13].contains("program a.elf: exit code 0")
            && !o[13].contains("demo.elf")
            && o[13].contains("summary: 5 passed, 0 failed, 0 programs broken, 0 results dropped, 0 omissions"),
    );
}
