//! debug: what a debugger, a tracer and a profiler use of Linux programs: `ptrace` (`hello-std trace`,
//! `xlibc.elf trace`), `execve` between 64 and 32 bit (`hello-std exec`), `/bin/sh` (`xlibc.elf exec shell`; the kernel needs
//! `derptool dash` for it), sampling and whole CPU `perf_event_open` and `arch_prctl` (`hello-std sample`). The programs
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
            "mount d0p1 -w",
            "run musl.elf trace",
            "run xlibc.elf trace",
            "run musl.elf sample",
            "settings set security.perf_event_paranoid 0",
            "run musl.elf sample wide",
            "echo alive",
            "run musl.elf exec",
            "run xlibc.elf exec trace",
            "echo alive",
            "run xlibc.elf exec shell",
            "run xlibc.elf exec ownsh",
        ],
    );
    let libc = ["process_vm", "short sleep", "syscall entry", "memory", "syscall exit", "single step", "end"];
    let tracer32 = ["exec event", "registers", "end", "poke of one register"];
    let results = [
        ("ptrace: a 64 bit program debugs and traces others", all_true(&o[1], "trace:", 88)),
        (
            "ptrace: a 32 bit program traces its child",
            libc.iter().all(|line| o[2].contains(&format!("libc: ptrace {line} ok"))),
        ),
        ("perf: samples in the mapped buffer, arch_prctl answers", all_true(&o[3], "sample:", 27)),
        (
            "perf: whole CPUs only with the paranoid level lowered",
            all_true(&o[5], "sample:", 28) && o[6].contains("alive"),
        ),
        ("execve: between 64 and 32 bit programs, also under ptrace", all_true(&o[7], "exec:", 50)),
        (
            "execve: a 32 bit tracer follows its child into a 64 bit program",
            tracer32.iter().all(|line| o[8].contains(&format!("exec: 32 bit tracer: {line} true")))
                && o[9].contains("alive"),
        ),
        (
            "shell: system, popen and #!/bin/sh find DerpOS's /bin/sh",
            o[10].lines().filter(|l| l.starts_with("shell:") && l.trim_end().ends_with(" true")).count() == 9,
        ),
        (
            "shell: a volume's own /bin/sh can be made and goes first",
            o[11].lines().filter(|l| l.starts_with("shell:") && l.trim_end().ends_with(" true")).count() == 4,
        ),
    ];
    for (name, ok) in results {
        r.check(name, ok);
    }
    if results.iter().any(|(_, ok)| !ok) {
        r.say(format!("debug: {:?} {:?} {:?} {:?} {:?} {:?}", o[1], o[2], o[3], o[5], o[7], o[8]));
        r.say(format!("debug: {:?} {:?}", o[10], o[11]));
    }
}
