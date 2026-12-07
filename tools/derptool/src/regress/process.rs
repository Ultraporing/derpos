//! process

use super::*;

pub fn g_process(r: &mut R) {
    let o = r.boot(
        r.u(),
        steps![
            "mount d0p1",
            "run demo.elf",
            "run demo.elf fault",
            "run demo.elf priv",
            "run demo.elf badptr",
            "run demo.elf memory",
            "run demo.elf count",
            "echo alive",
            "mount d0p1 -w",
            "run demo.elf copy hello.txt copy.txt",
            "cat copy.txt",
            "run demo.elf cat copy.txt",
            "run demo.elf cat missing.txt",
            "run demo.elf copy demo.elf two.elf",
            "run two.elf memory",
            "mount d0p1",
            "run demo.elf copy hello.txt no.txt",
            "mount d0p1 -w",
            "run demo.elf seek seek.txt",
            "run demo.elf libc",
            "run musl.elf a b",
            "run musl.elf ls /",
            "run musl.elf size hello.txt",
            "run musl.elf size nothing",
            "run musl.elf threads",
            "run musl.elf fork",
            "run musl.elf pipe",
            "run musl.elf bench",
            "run musl.elf signal",
            "mount d0p1 -w",
            "run demo.elf bigseek big.bin",
            "stat big.bin"
        ],
    );
    let mut extra = sv!["-cpu", "max"];
    extra.extend(r.u());
    let ov = r.boot(extra, steps!["mount d0p1", "run musl.elf avx"]);
    r.check(
        "AVX registers survive task switches",
        ov[1].contains("avx: sums [2400000.0, 4800000.0, 7200000.0, 9600000.0]"),
    );
    let ov = r.boot(r.u(), steps!["mount d0p1", "run musl.elf avx"]);
    r.check("without AVX the program notices", ov[1].contains("avx: not available"));
    let on = r.boot(
        r.u(),
        steps![
            "mount d0p1",
            "run nopie.elf a b",
            "run nopie.elf fork",
            "run nopie.elf threads",
            "run nopie.elf signal",
            "run nopie.elf ls /",
            "memmap",
            "memtest"
        ],
    );
    if !on[1].contains("sum 55") {
        let t = format!("nopie output: {:?}", &on.0[..8]);
        r.say(t);
    }
    r.check(
        "program linked at a fixed address runs",
        on[1].contains("sum 55, args [\"nopie.elf\", \"a\", \"b\"]")
            && on[5].contains("NOPIE.ELF")
            && on[7].contains("memtest: OK"),
    );
    r.check(
        "fixed address program: fork, threads, signals",
        on[2].contains("child sees 99")
            && on[3].contains("joined 8002000")
            && on[4].contains("child ended by signal 15"),
    );
    r.check("memmap shows the reserved range", on[6].contains("is kept free"));
    r.check("program seeks", o[18].contains("seek OK"));
    r.check(
        "big file (3 MiB) written in pieces, patched, read back by range",
        o.all().any(|x| x.contains("bigseek OK")) && o.all().any(|x| x.contains("big.bin: file, 3145731 bytes")),
    );
    r.check("C library style system calls", o[19].contains("libc OK"));
    r.check(
        "std program lists a directory",
        o[21].contains("file 18 HELLO.TXT") && o[21].contains("entries"),
    );
    r.check(
        "std program asks for file sizes",
        o[22].contains("hello.txt is 18 bytes") && o[23].contains("No such file"),
    );
    r.check(
        "std threads: spawn, join, mutex and channel",
        o[24].contains("threads: total 8002000 joined 8002000 seen [0, 1, 2, 3]"),
    );
    r.check(
        "fork, wait and execve",
        has_all(
            &o[25],
            &[
                "child sees 99",
                "parent value 1, waited true, status 7",
                "hello.txt is 18 bytes",
                "exec child finished true, status 0",
            ],
        ),
    );
    r.check(
        "pipe, dup2, fork and exec",
        o[26].contains("pipe: got \"hello.txt is 18 bytes\", status 0") && o[26].contains("write without reader -1"),
    );
    r.check(
        "signals: handler, default action, handler in a child",
        has_all(
            &o[28],
            &[
                "signal: handler ran 2 times",
                "child ended by signal 15",
                "handler in the child, status 5",
            ],
        ),
    );
    let bench = o[27]
        .lines()
        .filter(|l| l.starts_with("bench:"))
        .collect::<Vec<_>>()
        .join("\n");
    r.say(bench);
    r.check("syscall benchmark runs", o[27].contains("bench: open+read"));
    r.check(
        "Rust std program with musl",
        o[20].contains("sum 55") && o[20].contains("[\"musl.elf\", \"a\", \"b\"]"),
    );
    r.check(
        "program copies a file",
        o[9].contains("copied") && o[10].contains("Hello from FAT32"),
    );
    r.check("program reads a file", o[11].contains("Hello from FAT32"));
    r.check("program sees a missing file", o[12].contains("cat failed"));
    r.check(
        "program copies in several pieces",
        o[13].contains("copied") && o[14].contains("memory OK"),
    );
    r.check("program cannot write a read-only volume", o[16].contains("copy failed"));
    r.check("user program", o[1].contains("Hello from user mode"));
    r.check(
        "user cannot read kernel memory",
        o[2].contains("exception 14") && !o[2].contains("NOT STOPPED"),
    );
    r.check(
        "user cannot use cli",
        o[3].contains("exception 13") && !o[3].contains("NOT STOPPED"),
    );
    r.check(
        "system calls refuse bad input",
        o[4].contains("bad pointer refused") && o[4].contains("unknown call refused"),
    );
    r.check("user memory", o[5].contains("memory OK"));
    r.check(
        "sleep and exit code",
        o[6].contains("5 done") && o[6].contains("exit code 7"),
    );
    r.check("system survives", o[7].contains("alive"));
}

pub fn g_process_bg(r: &mut R) {
    // a short sleep keeps the program alive for ps and kill; the notices are waited for, not slept for
    let ob = r.boot(
        r.u(),
        steps![
            "mount d0p1",
            "ps",
            "run musl.elf sleep 4 &",
            "ps",
            "kill 1",
            Step::U("[1] musl.elf finished", 30.0),
            "ps",
            "run musl.elf ls / &",
            Step::U("[2] musl.elf finished", 30.0),
            "ps",
            "kill 99",
            "echo alive"
        ],
    );
    let bgall: String = ob.all().cloned().collect();
    if !bgall.contains("exit code 130") {
        let t = format!("background output: {:?}", &ob.0[..12]);
        r.say(t);
    }
    r.check(
        "background: nothing running at first",
        ob[1].contains("no programs in the background"),
    );
    r.check(
        "background: started, listed, killed",
        has_all(
            &bgall,
            &[
                "[1] started musl.elf",
                "running   musl.elf",
                "asked to end",
                "[1] musl.elf finished, exit code 130",
                "done (130)",
            ],
        ),
    );
    r.check(
        "background: its files are served at the prompt",
        has_all(
            &bgall,
            &["[2] started musl.elf", "file 18 HELLO.TXT", "[2] musl.elf finished"],
        ),
    );
    let last_nonempty = ob.all().rev().find(|x| !x.is_empty()).cloned().unwrap_or_default();
    r.check(
        "kill: unknown number refused, shell alive",
        bgall.contains("no such program") && last_nonempty.contains("alive"),
    );
}

pub fn g_win(r: &mut R) {
    let owin = r.boot(
        r.u(),
        steps![
            "mount d0p1 -w",
            "run win.exe one \"two three\"",
            "cat WINOUT.TXT",
            "rm WINOUT.TXT",
            "run winstd.exe a b",
            "run winstd.exe size HELLO.TXT",
            "run winstd.exe copy HELLO.TXT W.TXT",
            "cat W.TXT",
            "rm W.TXT",
            "run winstd.exe threads 12",
            "run winstd.exe dll",
            "run winstd.exe dllimport",
            "run winstd.exe dllrt",
            "reg NTUSER.HIV",
            "run winstd.exe reg \"Sub One\" \"\""
        ],
    );
    r.check(
        "Windows program with Rust std and the MSVC runtime",
        owin[4].contains("sum 55, args [\"A\", \"B\"]")
            && owin[5].contains("HELLO.TXT is 18 bytes")
            && owin[6].contains("copied 18 bytes")
            && owin[7].contains("Hello from FAT32!")
            && owin[9].contains("threads 12: shared 71994000, joined 71994000, received 71994000")
            && owin[10].contains("dll: add 42, counter 101 102, greeting \"hello from a DLL\", missing null true")
            && owin[11].contains("dllimport: add 42")
            && owin[12].contains("dllrt: counter 101 102")
            && owin[13].contains("Answer = REG_DWORD    42 (0x2a)")
            && owin[14]
                .contains("reg: status 0 kind 0 Greeting=\"Hello Registry\" missing 2 blob 0 kind 3 [1, 2, 3, 4, 5]")
            && owin[14].contains("reg: subkeys [\"Sub One\", \"Sub Two\"]"),
    );
    r.check(
        "Windows program: PE loaded, kernel32 calls, files",
        owin[1].contains("Hello from a Windows program")
            && owin[1].contains("command line: win.exe one \"two three\"")
            && owin[1].contains("HELLO.TXT has 18 bytes: Hello from FAT32!")
            && owin[1].contains("exit code 7")
            && owin[2].contains("written by a Windows program"),
    );
}
