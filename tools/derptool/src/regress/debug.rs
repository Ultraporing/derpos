//! debug: what a debugger, a tracer and a profiler use of Linux programs: `ptrace` (`hello-std trace`,
//! `xlibc.elf trace`), sampling and whole CPU `perf_event_open` and `arch_prctl` (`hello-std sample`). The programs
//! print the same lines on Linux.

use super::*;

/// Did the program come to its end with at least `lines` answers and none of them false?
fn all_true(out: &str, program: &str, lines: usize) -> bool {
    let answers = out.lines().filter(|l| l.starts_with(program));
    out.contains(&format!("{program} done"))
        && !answers.clone().any(|l| l.trim_end().ends_with(" false"))
        && answers.filter(|l| l.trim_end().ends_with(" true")).count() >= lines
}

pub fn g_debug(r: &mut R) {
    let mut extra = r.u();
    extra.extend(sv!["-cpu", "max", "-smp", "2"]);
    let o = r.boot(
        extra,
        steps![
            "mount d0p1",
            "run musl.elf trace",
            "run xlibc.elf trace",
            "run musl.elf sample",
            "settings set security.perf_event_paranoid 0",
            "run musl.elf sample wide",
            "echo alive",
        ],
    );
    let libc = ["process_vm", "short sleep", "syscall entry", "memory", "syscall exit", "single step", "end"];
    let results = [
        ("ptrace: a 64 bit program debugs and traces others", all_true(&o[1], "trace:", 81)),
        (
            "ptrace: a 32 bit program traces its child",
            libc.iter().all(|line| o[2].contains(&format!("libc: ptrace {line} ok"))),
        ),
        ("perf: samples in the mapped buffer, arch_prctl answers", all_true(&o[3], "sample:", 27)),
        (
            "perf: whole CPUs only with the paranoid level lowered",
            all_true(&o[5], "sample:", 28) && o[6].contains("alive"),
        ),
    ];
    for (name, ok) in results {
        r.check(name, ok);
    }
    if results.iter().any(|(_, ok)| !ok) {
        r.say(format!("debug: {:?} {:?} {:?} {:?}", o[1], o[2], o[3], o[5]));
    }
}
