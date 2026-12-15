//! process

use super::*;

/// One boot with the demo stick (user.img, the group's own copy) and the default CPU for everything that runs
/// programs from it. Every part starts with its own `mount`, which also sets read-only or writable again.
/// The stick of the filesystem detection test is the second disk (d1).
pub fn g_stick(r: &mut R) {
    let det = detect_disk(r);
    let mut p = Plan::default();
    let pipes = p.add(shell_pipes_steps());
    let main = p.add(process_steps());
    let noavx = p.add(steps!["mount d0p1", "run musl.elf avx"]);
    let nopie = p.add(nopie_steps());
    let bits32 = p.add(bits32_steps());
    let bg = p.add(bg_steps());
    let win = p.add(win_steps());
    let keys = p.add(input_steps());
    let detect = p.add(steps!["lsblk", "mount d1p1", "mount d1p2"]);
    let mut extra = r.u();
    extra.extend(r.ide_n(&det, "d1", 2, false));
    let all = r.boot(extra, p.steps);
    shell_pipes_checks(r, &all.seg(pipes));
    process_checks(r, &all.seg(main), &all.seg(noavx), &all.seg(nopie));
    bits32_checks(r, &all.seg(bits32));
    process_bg_checks(r, &all.seg(bg));
    win_checks(r, &all.seg(win));
    input_checks(r, &all.seg(keys));
    let od = all.seg(detect);
    r.check("lsblk names BitLocker and APFS", od[0].contains("BitLocker") && od[0].contains("APFS"));
    r.check("mount explains an unsupported volume", od[2].contains("APFS") && od[2].contains("not supported yet"));
}

/// signatures of filesystems DerpOS cannot mount are named: BitLocker in partition 1, APFS in partition 2
pub fn detect_disk(r: &R) -> String {
    let det = r.work.join("detect.img");
    let _ = fs::copy(&r.udisk, &det);
    let mut img =
        fs::OpenOptions::new().read(true).write(true).open(&det).unwrap_or_else(|e| fatal(&format!("detect.img: {e}")));
    let mut entries = vec![0u8; 512];
    let _ = img.seek(SeekFrom::Start(2 * 512));
    let _ = img.read_exact(&mut entries);
    let starts: Vec<u64> = (0..2).map(|i| u64_at(&entries, 128 * i + 32)).collect();
    let _ = img.seek(SeekFrom::Start(starts[0] * 512 + 3));
    let _ = img.write_all(b"-FVE-FS-");
    let _ = img.seek(SeekFrom::Start(starts[1] * 512 + 32));
    let _ = img.write_all(b"NXSB");
    "detect.img".to_string()
}

fn process_steps() -> Vec<Step> {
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
    ]
}

/// Keys and Ctrl+C: a program that never stops, one that reads raw keys, a line given up at the prompt. The serial
/// port is the keyboard here: byte 3 is Ctrl+C, byte 0x1B Esc, `ESC [ A` the Up key.
fn input_steps() -> Vec<Step> {
    let line = |text: &str| Step::N(format!("{text}\r").into_bytes());
    vec![
        Step::from("mount d0p1"),
        line("run demo.elf spin"),
        Step::A("spinning", 30.0),
        Step::N(vec![3]),
        Step::U("derp> ", 30.0),
        Step::from("echo one"),
        line("run demo.elf keys"),
        Step::A("raw mode", 30.0),
        Step::N(vec![0x1b]),
        Step::A("key 1b", 20.0),
        Step::N(b"\x1b[A".to_vec()),
        Step::A("key 41", 20.0),
        Step::N(b"q".to_vec()),
        Step::U("derp> ", 30.0),
        Step::from("echo two"),
        line("run demo.elf keys nosig"),
        Step::A("raw mode", 30.0),
        Step::N(vec![3]),
        Step::A("key 03", 20.0),
        Step::N(b"q".to_vec()),
        Step::U("derp> ", 30.0),
        Step::from("echo three"),
        Step::N(b"echo typed".to_vec()),
        Step::N(vec![3]),
        Step::U("derp> ", 30.0),
        Step::from("echo four"),
        // the keyboard (PS/2, through the QEMU monitor) as an event device and as console input records
        line("run demo.elf evdev"),
        Step::A("evdev ready", 30.0),
        Step::M("sendkey a".into()),
        Step::A("code 30 value 0", 20.0),
        Step::M("sendkey up".into()),
        Step::A("code 103 value 0", 20.0),
        Step::N(b"q".to_vec()), // from the serial terminal: a press and a release made of the character
        Step::U("derp> ", 30.0),
        Step::from("echo five"),
        line("run win.exe keys"),
        Step::A("console input", 30.0),
        Step::M("sendkey shift-b".into()),
        Step::A("key down 0 vk 42", 20.0),
        Step::M("sendkey up".into()),
        Step::A("state 100", 20.0),
        Step::N(b"q".to_vec()),
        Step::U("derp> ", 30.0),
        Step::from("echo six"),
    ]
}

fn input_checks(r: &mut R, o: &Outs) {
    r.check(
        "Ctrl+C stops a running program with exit code 130",
        has_all(&o[1], &["spinning", "^C", "exit code 130", "one"]),
    );
    r.check(
        "raw mode: Esc and the Up key arrive as bytes, the program keeps running",
        has_all(&o[2], &["raw mode", "key 1b", "key 5b", "key 41", "bye", "two"]) && !o[2].contains("exit code"),
    );
    r.check(
        "raw mode without ISIG: Ctrl+C is read as byte 3",
        has_all(&o[3], &["raw mode", "key 03", "bye", "three"]) && !o[3].contains("exit code"),
    );
    r.check("Ctrl+C at the prompt gives up the line", has_all(&o[4], &["^C", "four"]) && !o[4].contains("\ntyped\n"));
    if !o[5].contains("bye") || !o[6].contains("bye") {
        r.say(format!("event device output: {:?}\nconsole records output: {:?}", o[5], o[6]));
    }
    r.check(
        "event device: a Linux program reads presses and releases with KEY_ codes",
        has_all(
            &o[5],
            &[
                "device DerpOS keyboard, version 65537, types 3, poll 0",
                "code 30 value 1",
                "code 30 value 0",
                "code 103 value 1",
                "code 103 value 0",
                "code 16 value 0",
                "bye",
                "five",
            ],
        ),
    );
    r.check(
        "console input records: a Windows program reads key records with ReadConsoleInputW",
        has_all(
            &o[6],
            &[
                "console input",
                "peek same",
                "key down 1 vk 10 scan 2a",
                "key down 1 vk 42 scan 30 char 42 state 10",
                "key down 0 vk 42",
                "key down 1 vk 26 scan 48 char 0 state 100",
                "key down 0 vk 51 scan 10 char 71",
                "bye",
                "six",
            ],
        ),
    );
}

fn nopie_steps() -> Vec<Step> {
    steps![
        "mount d0p1",
        "run nopie.elf a b",
        "run nopie.elf fork",
        "run nopie.elf threads",
        "run nopie.elf signal",
        "run nopie.elf ls /",
        "memmap",
        "memtest"
    ]
}

/// The AVX check with `-cpu max` (the program is on the disk of the net group's boot).
pub fn avx_check(r: &mut R, ov: &Outs) {
    r.check(
        "AVX registers survive task switches",
        ov[1].contains("avx: sums [2400000.0, 4800000.0, 7200000.0, 9600000.0]"),
    );
}

fn process_checks(r: &mut R, o: &Outs, ov: &Outs, on: &Outs) {
    r.check("without AVX the program notices", ov[1].contains("avx: not available"));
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
    r.check("std program lists a directory", o[21].contains("file 18 HELLO.TXT") && o[21].contains("entries"));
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
        has_all(&o[28], &["signal: handler ran 2 times", "child ended by signal 15", "handler in the child, status 5"]),
    );
    let bench = o[27].lines().filter(|l| l.starts_with("bench:")).collect::<Vec<_>>().join("\n");
    r.say(bench);
    r.check("syscall benchmark runs", o[27].contains("bench: open+read"));
    r.check("Rust std program with musl", o[20].contains("sum 55") && o[20].contains("[\"musl.elf\", \"a\", \"b\"]"));
    r.check("program copies a file", o[9].contains("copied") && o[10].contains("Hello from FAT32"));
    r.check("program reads a file", o[11].contains("Hello from FAT32"));
    r.check("program sees a missing file", o[12].contains("cat failed"));
    r.check("program copies in several pieces", o[13].contains("copied") && o[14].contains("memory OK"));
    r.check("program cannot write a read-only volume", o[16].contains("copy failed"));
    r.check("user program", o[1].contains("Hello from user mode"));
    r.check("user cannot read kernel memory", o[2].contains("exception 14") && !o[2].contains("NOT STOPPED"));
    r.check("user cannot use cli", o[3].contains("exception 13") && !o[3].contains("NOT STOPPED"));
    r.check(
        "system calls refuse bad input",
        o[4].contains("bad pointer refused") && o[4].contains("unknown call refused"),
    );
    r.check("user memory", o[5].contains("memory OK"));
    r.check("sleep and exit code", o[6].contains("5 done") && o[6].contains("exit code 7"));
    r.check("system survives", o[7].contains("alive"));
}

/// A short sleep keeps the program alive for ps and kill; the notices are waited for, not slept for.
fn bg_steps() -> Vec<Step> {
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
        "echo alive",
    ]
}

fn process_bg_checks(r: &mut R, ob: &Outs) {
    let bgall: String = ob.all().cloned().collect();
    if !bgall.contains("exit code 130") {
        let t = format!("background output: {:?}", &ob.0[..12]);
        r.say(t);
    }
    r.check("background: nothing running at first", ob[1].contains("no programs in the background"));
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
        has_all(&bgall, &["[2] started musl.elf", "file 18 HELLO.TXT", "[2] musl.elf finished"]),
    );
    let last_nonempty = ob.all().rev().find(|x| !x.is_empty()).cloned().unwrap_or_default();
    r.check(
        "kill: unknown number refused, shell alive",
        bgall.contains("no such program") && last_nonempty.contains("alive"),
    );
}

fn win_steps() -> Vec<Step> {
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
        "run winstd.exe reg \"Sub One\" \"\"",
        // the program and its DLL in a folder that is not the current one
        "mkdir APP",
        "cp winstd.exe APP/winstd.exe",
        "mv testdll.dll APP/testdll.dll",
        "run APP/winstd.exe dll",
        "run APP/winstd.exe dllimport",
        "mv APP/testdll.dll testdll.dll",
        "rm APP/winstd.exe",
        "rm APP",
        "run winstd.exe files T",
        "run winstd.exe sync",
        "run winstd.exe memtime",
        "run winstd.exe procs winstd.exe",
        "run winstd.exe tls",
        "mkdir Windows",
        "mkdir Windows/System32",
        "cp testdll.dll Windows/System32/msvcr120.dll",
        "run winstd.exe crtsys",
        "run winstd.exe shlwapi",
        "run winstd.exe once",
        "run winstd.exe badthread",
        "echo alive",
        "run winstd.exe race",
        "echo alive",
        "run winstd.exe badptr",
        "echo alive",
    ]
}

fn win_checks(r: &mut R, owin: &Outs) {
    let windows_says = [
        "again: 183",
        "list: [\"one.txt:5\", \"sub/\", \"two.log:10\"]",
        "find *.txt: Ok([\"one.txt\"])",
        "find ?wo.*: Ok([\"two.log\"])",
        "find none: Err(2)",
        "kinds: true false",
        "missing: ffffffff 2",
        "edit: 456789 012345ab",
        "handle: 1 5 3 1 1 hel",
        "copy: 1 0 80",
        "drive: 3 1",
        "list: [\"copy.txt:3\", \"moved.log:8\", \"one.txt:3\", \"sub/\"]",
        "delete a folder: true",
        "remove a file as folder: true",
        "remove a full folder: 145",
        "temp: true",
        "files: done, true",
        "past end: 0",
        "after cutting: 0",
        "copy onto itself: 0 32 12345",
        "move onto itself: 1 12345",
        "new name in capitals: 1 Ok([\"A.TXT\"])",
        "move onto a file: 0 183",
        "replace it: 1 - 12345",
        "replace with nothing: 0 12345",
        "delete while open: 0 32",
        "no information: 0 5",
        "grow: 1 2097152",
        "big copy: 1 true",
        "there at once: true",
        "temp path: true",
        "edges: done",
    ];
    let missing: Vec<&str> = windows_says.iter().filter(|line| !owin[23].contains(**line)).copied().collect();
    if !missing.is_empty() {
        println!("files: not as on Windows: {missing:?}\n{}", owin[23]);
    }
    r.check("Windows program: files and folders behave as on Windows", missing.is_empty());
    // the files in windows/ are what the same program printed on Windows
    let as_on_windows = [
        (
            24,
            include_str!("windows/sync.txt"),
            "Windows program: events, semaphores, waits and threads behave as on Windows",
        ),
        (25, include_str!("windows/memtime.txt"), "Windows program: memory, time and locale behave as on Windows"),
        (26, include_str!("windows/procs.txt"), "Windows program: child processes and pipes behave as on Windows"),
        (27, include_str!("windows/tls.txt"), "Windows program: thread local storage of a DLL behaves as on Windows"),
        (31, include_str!("windows/crtsys.txt"), "Windows program: a runtime DLL comes from the installed Windows"),
        (32, include_str!("windows/shlwapi.txt"), "Windows program: the path and string functions of shlwapi"),
        (33, include_str!("windows/once.txt"), "Windows program: one-time initialization behaves as on Windows"),
    ];
    for (step, expected, check) in as_on_windows {
        if !owin[step].contains(expected) {
            println!("not as on Windows:\n{}", owin[step]);
        }
        r.check(check, owin[step].contains(expected));
    }
    r.check(
        "Windows program: a thread function that is no address ends the program only",
        owin[34].contains("starting a thread nowhere")
            && !owin[34].contains("still here")
            && owin[35].contains("alive"),
    );
    r.check(
        "Windows program: window classes and brushes from four threads",
        owin[36].contains("race: done, 4 threads") && owin[37].contains("alive"),
    );
    r.check(
        "Windows program: addresses at the end of memory are refused",
        owin[38].contains("badptr: done") && owin[39].contains("alive"),
    );
    r.check(
        "Windows program: DLLs are found beside the program first",
        owin[18].contains("dll: add 42, counter 101 102") && owin[19].contains("dllimport: add 42"),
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

/// 32 bit programs in compatibility mode (`elf32.rs`), and what they must not be able to do.
fn bits32_steps() -> Vec<Step> {
    steps![
        "mount d0p1",
        "run x86.elf",
        "run x86.elf jump",
        "run x86.elf syscall",
        "run x86.elf fault",
        "run demo.elf int80",
        "run xlibc.elf",
        "run x86.elf tls",
        "run x86.elf",
        "run xbad.elf",
        "echo alive",
        "run demo.elf hostile",
        "run demo.elf badstack",
        "echo alive",
        "run demo.elf eatmem",
        "echo alive"
    ]
}

fn bits32_checks(r: &mut R, o: &Outs) {
    let works = |out: &str| {
        [
            "hello from 32 bit",
            "kernel pointer refused",
            "heap and mappings work",
            "vectors written",
            "registers kept",
            "thread storage kept",
            "exit code 7",
        ]
        .iter()
        .all(|w| out.contains(w))
    };
    r.check("32 bit program: system calls, preemption, exit code", works(&o[1]));
    let stopped = |out: &str, exception: &str| out.contains(exception) && !out.contains("NOT STOPPED");
    r.check("32 bit program cannot jump to 64 bit code", stopped(&o[2], "CPU exception 11"));
    r.check("32 bit program cannot use syscall", stopped(&o[3], "CPU exception 6"));
    r.check("32 bit program cannot read the kernel", stopped(&o[4], "CPU exception 14"));
    r.check("64 bit program using int 80h is stopped", stopped(&o[5], "CPU exception 128"));
    let libc = ["libc: hello 32 2.500", "libc: heap 1000 3145728", "libc: open -1 errno 2", "exit code 7"];
    r.check("32 bit program with a C library: printf, malloc, errno", libc.iter().all(|w| o[6].contains(w)));
    let taken_back = o[7].contains("stack segment taken back") && o[7].contains("exit code 3");
    r.check("32 bit program: an emptied stack segment and event records", taken_back);
    r.check("32 bit programs run again afterwards", works(&o[8]) && o[10].contains("alive"));
    r.check("an interpreter with damaged headers is refused", o[9].contains("damaged interpreter"));
    r.check(
        "system calls with impossible arguments are refused",
        o[11].contains("bad thread storage refused") && o[11].contains("bad directory position refused"),
    );
    r.check(
        "memory of ended children comes back, and a program cannot take the last of it",
        o[14].contains("memory came back") && o[14].contains("refused in time") && o[15].contains("alive"),
    );
    r.check(
        "a signal without room on the stack ends the program only",
        o[12].contains("signal without a stack") && o[12].contains("exit code 139") && o[13].contains("alive"),
    );
}
