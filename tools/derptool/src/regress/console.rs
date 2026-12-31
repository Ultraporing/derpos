//! console

use super::*;

/// One boot with the default configuration for all the tests that only need the console: shell, timer, Unicode,
/// history, the four CPUs and the crypto selftest. The history comes first (its recall depends on what was typed
/// before); the tests that change global state (memtest, the breakpoint) come last.
pub fn g_shell(r: &mut R) {
    let mut p = Plan::default();
    // command history with the arrow keys (ESC [ A is Up, ESC [ B is Down)
    let hist = p.add(steps!["echo first", "echo second", b"\x1b[A", b"\x1b[A\x1b[A", b"\x1b[A\x1b[A\x1b[B\x1b[B"]);
    let basic = p.add(steps!["help", "mem", "uptime", Step::W(5.0), "uptime"]);
    let date = p.add(steps!["date -u \"+%F %T UTC\""]);
    // UTF-8 on the serial line: echo of the typed line and the output of echo
    let text = "€ éà ΔЖ 中文 é \u{1F600}";
    let utf = p.add(steps![
        format!("echo {text}"),
        b"echo a\xffb\xe2\x82", // invalid byte, truncated sequence before Enter
        b"echo \xc0\xaf/\xed\xa0\x80/\xf4\x90\x80\x80", // overlong, surrogate, too large
        "echo x中\x7f\x7fy",
        "echo xé\x7fy",
        format!("echo {}.", "中".repeat(90)),
        "echo ok"
    ]);
    let quote = p.add(steps!["set X=5", "echo '$X' \"a  b\" 'c d'", "echo 'x|y' | wc", "echo $X"]);
    let smp = p.add(steps![
        "cpus",
        "threadtest",
        "threads",
        "sleeptest",
        "top -n 1",
        "schedbench",
        "schedbench",
        "schedbench",
        "cpus"
    ]);
    let crypto = p.add(steps!["selftest"]);
    let mem = p.add(steps!["memtest", "int3"]);
    let security = p.add(steps!["security"]);
    let all = r.boot(vec![], p.steps);

    let o = all.seg(basic);
    r.check("help", o[0].contains("shutdown"));
    let o2 = all.seg(mem);
    r.check("memtest", o2[0].contains("memtest: OK"));
    r.check("int3", o2[1].contains("returned from breakpoint"));
    let ticks = |t: &str| -> Option<i64> { t.split('(').nth(1)?.split_whitespace().next()?.parse().ok() };
    match (ticks(&o[2]), ticks(&o[3])) {
        (Some(a), Some(b)) => r.check(&format!("timer rate ({} ticks in ~5 s)", b - a), (350..=800).contains(&(b - a))),
        _ => r.check("timer rate", false),
    }

    let o = all.seg(security);
    r.check(
        "the physical memory map is there and supervisor only",
        o[0].contains("physical memory map: at 0xffff800000000000"),
    );
    r.check(
        "no identity map in the page tables of the kernel and of programs",
        o[0].contains("identity map: not in the page tables of the kernel and of programs"),
    );
    r.check(
        "no page of the kernel image is both writable and executable",
        o[0].contains("kernel image pages:            none both writable and executable"),
    );
    r.check(
        "the kernel image, heap and stacks are in the upper half",
        o[0].contains("kernel image, heap and stacks: in the upper half"),
    );
    // the machine's CPU has it (`accel_args`): every test of a program runs with it
    r.check(
        "SMAP and SMEP are on",
        o[0].contains("SMAP (kernel reads program memory only on purpose): on")
            && o[0].contains("SMEP (no kernel code from user pages): on"),
    );

    let o = all.seg(hist);
    r.check("Up recalls the last command", o[2].matches("second").count() == 2);
    r.check("Up twice recalls an older one", o[3].matches("first").count() == 2);
    r.check("Down returns to an empty line", !o[4].contains("\nfirst\n") && !o[4].contains("\nsecond\n"));

    let o = all.seg(date);
    r.check("date shows the clock", find_utc(&o[0]).map(|t| (t - now_secs()).abs() < 600.0).unwrap_or(false));

    let o = all.seg(utf);
    r.check("UTF-8 echo", o[0].matches(text).count() == 2);
    r.check("invalid UTF-8 shows U+FFFD", o[1].contains("\na\u{FFFD}b\u{FFFD}\n"));
    r.check(
        "overlong, surrogate and too large are rejected",
        o[2].contains(&format!("\n{}/{}/{}\n", "\u{FFFD}".repeat(2), "\u{FFFD}".repeat(3), "\u{FFFD}".repeat(4))),
    );
    // DEL removes the wide character (two columns), the next one the space or x before it
    r.check("backspace over a wide character", o[3].contains(&format!("x中{}y\ny\n", "\x08 \x08".repeat(3))));
    r.check("backspace over a combining mark", o[4].contains("xé\x08 \x08y\nxy\n"));
    r.check("long line of wide characters", o[5].contains(&format!("\n{}.\n", "中".repeat(90))));
    r.check("console alive after Unicode", o[6].contains("\nok\n"));

    let qo = all.seg(quote);
    r.check(
        "shell: single quotes keep $X and | as text",
        qo[1].contains("$X a  b c d")
            && qo[2].contains("1 lines, 1 words, 4 bytes")
            && qo[3].split('\n').nth(1) == Some("5"),
    );

    let o = all.seg(smp);
    r.check("four CPUs started", o[0].contains("CPU 3: APIC id 3"));
    r.check("threads on all CPUs", o[1].contains("threadtest: OK") && o[1].contains("4 CPU(s) used"));
    r.check(
        "the thread list shows CPU time, level and last CPU per thread",
        o[2].contains("ms CPU") && o[2].contains("level") && o[2].contains("last on CPU"),
    );
    // idle CPUs take threads from the busy queues: the 16 threads of threadtest outnumber the CPUs
    let steals: u64 = o[8].lines().filter_map(|l| l.split(", ").nth(2)?.split(' ').next()?.parse::<u64>().ok()).sum();
    r.check("idle CPUs steal threads from busy queues", steals > 0);
    r.check("sleeps finer than a tick (sleeptest)", o[3].contains("sleeptest: OK"));
    for (n, tag) in [(1, "threadtest:"), (3, "sleeptest:"), (5, "schedbench:"), (6, "schedbench:"), (7, "schedbench:")]
    {
        println!("    {}", o[n].lines().find(|l| l.starts_with(tag)).unwrap_or("no output"));
    }
    r.check(
        "top shows CPU load, memory, threads and the sorting",
        o[4].contains("4 CPUs")
            && o[4].contains("CPU3 ")
            && o[4].contains("Mem ")
            && o[4].contains("MiB used")
            && o[4].contains("CPU%")
            && o[4].contains("sorted by cpu"),
    );

    let o = all.seg(crypto);
    r.check("checksum, compression and TLS crypto selftest", all_passed(&o[0]));
}

/// `selftest` ran all its tests and none failed. How many there are depends on the processor and the build.
fn all_passed(out: &str) -> bool {
    out.lines().any(|line| {
        let mut words = line.trim().strip_prefix("selftest: ").unwrap_or("").split(' ');
        let count = |word: Option<&str>| word.and_then(|w| w.parse::<u32>().ok());
        let (done, all) = (count(words.next()), count(words.nth(1)));
        done.is_some_and(|n| n >= 90) && done == all && words.next() == Some("passed")
    })
}

pub fn shell_pipes_steps() -> Vec<Step> {
    steps![
        "mount d0p1 -w",
        "echo hello > r.txt",
        "cat r.txt",
        "echo more >> r.txt",
        "cat r.txt | wc",
        "ls | grep -i demo",
        "ls | sort -r | head -2",
        "echo \"a|b > c\"",
        "echo x | nosuch",
        "echo one two | tee t.txt",
        "cat t.txt",
        "echo apple banana | rev",
        "grep hello r.txt",
        "echo a > ",
        "source S.SH",
        "echo $WHO",
        "set",
        "unset WHO",
        "echo [$WHO]",
        "source R.SH",
        "source nothing.sh",
        "find tone",
        "find / -",
        "du",
        "stat hello.txt",
        "hexdump hello.txt 16",
        "cmp hello.txt hello.txt",
        "cmp hello.txt demo.elf",
        "write w1 abc",
        "stat w1",
        "write -a w2 ab",
        "write -a w2 cd",
        "write -a w2 ef",
        "cat w2",
        "stat w2",
        "write -x w3 00 ff 7a4142",
        "hexdump w3",
        "write -a -x w3 0a",
        "stat w3",
        "write w4 a\\tb\\n\\x41\\\\z\\q\\x4",
        "hexdump w4",
        "write -x w5 abc",
        "write -x w5 12 zz",
        "stat w5",
        "write -x r1 00 11 22 33",
        "write -x -o 2 -i r1 aa bb",
        "hexdump r1",
        "write -x -o 0 -i r1 ee",
        "write -x -o 7 -i r1 ff",
        "hexdump r1",
        "write -x -o 1 r1 99",
        "hexdump r1",
        "cut r1 1 2",
        "hexdump r1",
        "cut r1 4 100",
        "hexdump r1",
        "cut r1 9 1",
        "write -a -o 1 r1 x",
        "write -o 9 -i r1 x",
        "write -i r1 x",
        "stat r1",
        "write -x big2.bin 00",
        "write -x -o 199999 big2.bin ff",
        "write -x -o 100000 -i big2.bin 41 42 43",
        "stat big2.bin",
        "sum big2.bin",
        "peek big2.bin 200000 3",
        "cut big2.bin 100000 3",
        "sum big2.bin",
        "peek big2.bin 199997 3",
        "write -x -o -5 r1 aa",
        "write -x -o abc r1 aa",
        "write -x -o 99999999999999999999999 r1 aa",
        "cut r1 -1 2",
        "cut r1 1 -2",
        "cut r1 1 0",
        "cut r1 9 1",
        "cut r1",
        "poke r1 -3 x",
        "hexdump r1",
        "write -x -o 6 r1 ff",
        "stat r1"
    ]
}

pub fn shell_pipes_checks(r: &mut R, op: &Outs) {
    r.check("redirect: > and >> write files", op[2].contains("hello") && op[2].contains("hello"));
    r.check("pipe: cat | wc", op[4].contains("2 lines, 2 words"));
    r.check("pipe: ls | grep", op[5].contains("DEMO.ELF") && !op[5].contains("MUSL.ELF"));
    r.check("pipe: ls | sort -r | head -2", op[6].matches('\n').count() == 3);
    r.check("quotes protect | and >", op[7].contains("a|b > c"));
    r.check("pipe into a non-filter is refused", op[8].contains("cannot read from a pipe"));
    r.check(
        "source: runs a script with variables",
        op[14].contains("hello world") && op[14].contains("ediwdlrow") && !op[14].contains("a test script"),
    );
    r.check(
        "variables: $NAME, set and unset",
        op[15].contains("world") && op[16].contains("WHO=world") && op[18].contains("[]"),
    );
    r.check(
        "source: nesting is limited, missing file reported",
        op[19].contains("nested too deeply") && op[20].contains("source:"),
    );
    r.check(
        "find and du",
        op[21].contains("/TONE.WAV")
            && op[21].contains("1 found")
            && op[23].contains("bytes in")
            && op[23].contains("files"),
    );
    r.check(
        "stat, hexdump and cmp",
        op[24].contains("file, 18 bytes")
            && op[25].contains("00000000  ")
            && op[26].contains("identical, 18 bytes")
            && op[27].contains("differ at byte"),
    );
    r.check(
        "tee, rev and grep with a file",
        op[10].contains("one two")
            && op[11].contains("ananab elppa")
            && op[12].contains("hello")
            && op[13].contains("file name is missing"),
    );
    write_command_checks(r, op);
    insert_cut_checks(r, op);
}

/// `write`: no newline, `-a`, `-x`, escapes, bad hex (steps 28 and up of `shell_pipes_steps`).
pub fn write_command_checks(r: &mut R, op: &Outs) {
    r.check("write adds no newline", op[29].contains("w1: file, 3 bytes"));
    r.check("write -a appends (and creates)", op[33].contains("abcdef") && op[34].contains("w2: file, 6 bytes"));
    r.check(
        "write -x writes bytes including 00 and ff",
        op[36].contains("00 ff 7a 41 42 ") && op[38].contains("w3: file, 6 bytes"),
    );
    r.check(
        "write escapes: \\n \\t \\\\ \\xHH, unknown ones stay",
        op[40].contains("61 09 62 0a 41 5c 7a 5c 71 5c 78 34 "),
    );
    r.check(
        "write -x: bad hex is an error and writes nothing",
        op[41].contains("odd number")
            && op[42].contains("not a hex digit")
            && (op[43].contains("no such file") || op[43].contains("not found")),
    );
}

/// `write -o`, `-i` and `cut` (steps 44 and up of `shell_pipes_steps`).
pub fn insert_cut_checks(r: &mut R, op: &Outs) {
    r.check(
        "write -o -i inserts in the middle, at the start and at the end",
        op[46].contains("00 11 aa bb 22 33 ") && op[49].contains("ee 00 11 aa bb 22 33 ff "),
    );
    r.check("write -o overwrites at an offset", op[51].contains("ee 99 11 aa bb 22 33 ff "));
    r.check(
        "cut: middle, past the end",
        op[53].contains("ee aa bb 22 33 ff ") && op[55].contains("ee aa bb 22 ") && !op[55].contains("33"),
    );
    r.check(
        "write -o and cut: bad offsets and flags are errors",
        op[56].contains("offset 9 is past the end of the file (size 4)")
            && op[57].contains("cannot be used together")
            && op[58].contains("offset 9 is past the end of the file (size 4)")
            && op[59].contains("needs -o")
            && op[60].contains("r1: file, 4 bytes"),
    );
    r.check(
        "offsets: negative, not a number, too large, past the end; the file stays",
        op[70].contains("offset must not be negative: -5")
            && op[71].contains("offset is not a number: abc")
            && op[72].contains("offset too large: 99999999999999999999999")
            && op[73].contains("offset must not be negative: -1")
            && op[74].contains("length must not be negative: -2")
            && op[75].contains("nothing to remove")
            && op[76].contains("offset 9 is past the end of the file (size 4)")
            && op[77].contains("usage: cut <file> <offset> <length>")
            && op[78].contains("offset must not be negative: -3")
            && op[79].contains("ee aa bb 22 ")
            && !op[79].contains("ee aa bb 22 aa"),
    );
    r.check("write -o behind the end fills the gap with zeros", op[81].contains("r1: file, 7 bytes"));
    r.check(
        "insert and cut over many blocks",
        op[64].contains("big2.bin: file, 200003 bytes")
            && op[65].contains("200003 bytes, sum 453")
            && op[66].contains("00 00 ff ")
            && op[68].contains("200000 bytes, sum 255")
            && op[69].contains("00 00 ff "),
    );
}

pub fn g_smp16(r: &mut R) {
    let vm = r.boot(sv!["-cpu", "max"], steps!["virt", "vmtest", "vmtest"]);
    r.check(
        "a real mode guest runs under AMD-V",
        vm[0].contains("virtual machines: no") || vm[1].contains("vmtest: OK") && vm[2].contains("vmtest: OK"),
    );
    let om = r.boot(sv!["-smp", "16", "-m", "16384"], steps!["mem", "cpus", "memtest", "threadtest"]);
    r.check(
        "16 CPUs and 16 GiB are used",
        om[0].contains("free of 16")
            && om[1].contains("CPU 15: APIC id 15")
            && om[2].contains("memtest: OK")
            && om[3].contains("16 CPU(s) used"),
    );
}
