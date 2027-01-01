//! process

mod bits32;
mod overlay;
mod winapps;
mod windows;
mod writes;

use super::*;

use bits32::{bits32_checks, bits32_steps};
use overlay::{overlay_checks, overlay_steps};
use winapps::{apps_checks, apps_steps};
use windows::{win_checks, win_steps};
use writes::{writes_checks, writes_steps};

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
    let unix = p.add(steps!["mount d0p1", "run musl.elf unixsock"]);
    let win = p.add(win_steps());
    let keys = p.add(input_steps());
    let detect = p.add(steps!["lsblk", "mount d1p1", "mount d1p2"]);
    // last: it lets the volume look like an installed Windows
    let writes = p.add(writes_steps());
    let apps = p.add(apps_steps());
    // after `apps`: the second partition is DerpFS then, the store of the write overlay
    let overlay = p.add(overlay_steps());
    // the very last: it starts the desktop, which a 32 bit program with a window needs
    let desk = p.add(steps!["mount d0p1", "gui", "run z32net.exe notices"]);
    let mut extra = r.u();
    extra.extend(r.ide_n(&det, "d1", 2, false));
    let all = r.boot(extra, p.steps);
    shell_pipes_checks(r, &all.seg(pipes));
    process_checks(r, &all.seg(main), &all.seg(noavx), &all.seg(nopie));
    bits32_checks(r, &all.seg(bits32));
    process_bg_checks(r, &all.seg(bg));
    let un = all.seg(unix);
    r.check(
        "named Unix sockets: bind, listen, connect, accept, across fork",
        un[1].contains("unix ok") && un[1].contains("unix fork ok"),
    );
    win_checks(r, &all.seg(win));
    writes_checks(r, &all.seg(writes));
    apps_checks(r, &all.seg(apps));
    overlay_checks(r, &all.seg(overlay));
    input_checks(r, &all.seg(keys));
    r.check(
        "32 bit Windows program: WSAAsyncSelect tells a window",
        !crate::c32::available() || all.seg(desk)[2].contains("c32net: notices ok"),
    );
    let od = all.seg(detect);
    r.check("lsblk names BitLocker and APFS", od[0].contains("BitLocker") && od[0].contains("APFS"));
    r.check("mount explains an unsupported volume", od[2].contains("APFS") && od[2].contains("damaged APFS"));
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
        "stat big.bin",
        "run musl.elf sys",
        "run musl.elf poll",
        "run musl.elf epoll",
        "run musl.elf mm",
        "run musl.elf faults",
        "run musl.elf dri",
        "run musl.elf memfd"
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
    let faults = [
        "faults: segv true fpe true ill true trap true",
        "faults: fatal 21 11 11",
        "faults: restart true",
        "faults: interrupt true",
        "faults: sigsuspend true sigchld true",
    ];
    r.check("CPU faults as signals, SA_RESTART, rt_sigsuspend and SIGCHLD", has_all(&o[36], &faults));
    r.check("without Linux's display driver there is no /dev/dri", o[37].contains("dri: no render node, error 2"));
    let memfd = [
        "memfd: mappings share true",
        "memfd: grown by write true",
        "memfd: private mapping is a copy true",
        "memfd: hole reads zero true",
        "memfd: seals 0 2 true true",
        "memfd: mapping outlives the file true",
        "memfd: requeue moved 1, wrong value refused true, woken 1, waiter 0",
        "memfd: inodes are numbers true",
        "memfd: private part at an offset true",
        "memfd: write of nothing 0, size 12288",
        "memfd: long name refused true",
        "memfd: futex across fork woken 1, child status 0",
        "memfd: a stale waiter takes no wake true",
    ];
    r.check("memfd with shared mappings and seals, futex requeue", has_all(&o[38], &memfd));
    r.check(
        "mprotect, munmap, mremap: rights restrict, memory goes back, late writes are harmless",
        has_all(
            &o[35],
            &[
                "mm: read only true true true, no rights true true, back true",
                "mm: data does not run true",
                "mm: munmap true true true, mprotect over the hole -1 errno 12",
                "mm: 1500 MiB taken and given back, zeroed true",
                "mm: mremap kept true, old gone true, shrunk true",
                "mm: file \"Hello\", zero behind true",
                "mm: file mapping is read only true",
                "mm: a writing thread is stopped true",
                "mm: late writes 4 4",
                "mm: done",
            ],
        ),
    );
    if !o[35].contains("mm: done") {
        r.say(format!("mm output: {:?}", o[35]));
    }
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
    r.check("memmap lists the firmware's memory", on[6].contains("runtime data"));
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
    r.check(
        "more Linux system calls: signal stack, limits, prctl, readlink, pwrite, mremap",
        has_all(
            &o[32],
            &[
                "sys: small signal stack refused -1 errno 12",
                "sys: sigaltstack kept true",
                "sys: handler on the signal stack true",
                "sys: handler without SA_ONSTACK stays on the stack true",
                "sys: stack limit 0 8388608 bad resource -1",
                "sys: prlimit nofile 0 true",
                "sys: prlimit of another process -1",
                "sys: prctl name \"derp-prog\"",
                "sys: prctl unknown option -1",
                "sys: process group is own true session is own true",
                "sys: getrusage 0 first word 0",
                "sys: times counts true",
                "sys: clock_getres 0 10000000 bad clock -1",
                "sys: readlink of a file -1 errno 22, of a missing file -1 errno 2",
                "sys: faccessat2 0 then -1 errno 2",
                "sys: mremap grew and kept the contents true",
                "sys: mremap with a bad address -1 errno 22",
                "sys: pwrite wrote 2, file is \"aaZZb\"",
                "sys: pwrite on the terminal -1 errno 29",
                "sys: done",
            ],
        ),
    );
    r.check(
        "poll, ppoll, select, pselect6 on pipes with size caps and bad pointers",
        has_all(
            &o[33],
            &[
                "poll: empty pipe 0 revents 0",
                "poll: write end 1 revents 4",
                "poll: pipe with data 1 revents 1",
                "poll: bad descriptor 1 revents 32",
                "poll: bad pointer -1 errno 14",
                "poll: too many entries -1 errno 22",
                "ppoll: 1 revents 1",
                "ppoll: bad mask size -1 errno 22",
                "select: readable 1 bit 1",
                "select: writable 1 bit 1",
                "select: too many descriptors -1 errno 22",
                "select: bad descriptor -1 errno 9",
                "select: drained pipe 0",
                "pselect6: writable 1",
                "poll: writer closed hangup true",
            ],
        ),
    );
    r.check(
        "chdir, getcwd, openat with a directory, statx, pread beyond 1 MiB",
        has_all(
            &o[33],
            &[
                "cwd: start /",
                "cwd: chdir 0 now /subd",
                "cwd: open through .. true",
                "cwd: back 0 now /",
                "cwd: missing -1 errno 2",
                "cwd: a file -1 errno 20",
                "cwd: tiny buffer null true errno 34",
                "openat: directory true",
                "openat: read 18 through the directory",
                "openat: bad directory -1 errno 9",
                "fchdir: 0 now /subd",
                "statx: 0 size 18 regular true",
                "statx: by descriptor 0 size 18",
                "statx: missing -1 errno 2",
                "statx: bad flags -1 errno 22",
                "pread: 8 bytes at 1.5 MiB right true",
                "pread: past the end 0",
                "poll: done",
            ],
        ),
    );
    r.check(
        "signalfd, inherited epoll, epoll on the terminal, edge triggering",
        has_all(
            &o[34],
            &[
                "epoll: add stdin 0 ready 0",
                "epoll: stdout ready 1 data 11",
                "epoll: signalfd empty -1 errno 11",
                "epoll: signalfd in epoll 0 1 data 12",
                "epoll: signalfd read 128 signal 10 then 0",
                "epoll: signalfd short read -1 errno 22",
                "epoll: signalfd bad mask -1 errno 14",
                "epoll: edge 1 0 1",
                "epoll: child waits 1 data 14",
                "epoll: child changes 0",
                "epoll: parent after child 1 data 15",
                "epoll: through a copy 1",
                "epoll: all closed 0",
                "epoll: watched and closed 300",
            ],
        ),
    );
    r.check(
        "epoll, eventfd, timerfd, sendfile, nonblocking pipes, F_DUPFD",
        has_all(
            &o[34],
            &[
                "epoll: eventfd empty -1 errno 11",
                "epoll: eventfd read 8 value 7",
                "epoll: eventfd semaphore 8 8 -1",
                "epoll: eventfd short read -1 errno 22",
                "epoll: eventfd bad flags -1 errno 22",
                "epoll: add pipe 0",
                "epoll: add twice -1 errno 17",
                "epoll: empty pipe 0",
                "epoll: pipe with data 1 events 1 data 77",
                "epoll: FIONREAD 0 bytes 3",
                "epoll: nonblocking pipe empty -1 errno 11",
                "epoll: O_NONBLOCK in F_GETFL true",
                "epoll: eventfd ready 1",
                "epoll: oneshot is off now 0",
                "epoll: after mod 1 data 6",
                "epoll: del again -1 errno 2",
                "epoll: mod missing -1 errno 2",
                "epoll: writer closed 1 hangup true",
                "epoll: regular file -1 errno 1",
                "epoll: bad descriptor -1 errno 9",
                "epoll: not an epoll -1 errno 22",
                "epoll: itself -1 errno 22",
                "epoll: bad pointer -1 errno 14",
                "epoll: no events asked -1 errno 22",
                "epoll: too many events -1 errno 22",
                "epoll: bad buffer -1 errno 14",
                "epoll: bad flags -1 errno 22",
                "epoll: timer not yet -1 errno 11",
                "epoll: timer ready true",
                "epoll: timer read 8 expirations 1",
                "epoll: gettime of a spent timer 0 0 0",
                "epoll: interval timer read 8 counted several true",
                "epoll: interval kept 0 20000000",
                "epoll: disarmed -1",
                "epoll: bad time -1 errno 22",
                "epoll: bad clock -1 errno 22",
                "epoll: full pipe took 65536 then errno 11",
                "epoll: bad pipe flags -1 errno 22",
                "epoll: sendfile with offset sent 12 offset now 18",
                "epoll: sendfile from the position 5",
                "epoll: sendfile bad offset -1 errno 14",
                "epoll: sendfile from a pipe -1 errno 22",
                "epoll: sendfile bad descriptor -1 errno 9",
                "epoll: F_DUPFD from 20 gives true",
                "epoll: dup3 same descriptor -1 errno 22",
                "epoll: dup3 to 30 30",
                "epoll: done",
            ],
        ),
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
