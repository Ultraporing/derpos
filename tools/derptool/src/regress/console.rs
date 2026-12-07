//! console

use super::*;

pub fn g_shell(r: &mut R) {
    // the console, timer, memory
    let o = r.boot(
        vec![],
        steps!["help", "mem", "memtest", "int3", "uptime", Step::W(5.0), "uptime"],
    );
    r.check("help", o[0].contains("shutdown"));
    r.check("memtest", o[2].contains("memtest: OK"));
    r.check("int3", o[3].contains("returned from breakpoint"));
    let ticks = |t: &str| -> Option<i64> { t.split('(').nth(1)?.split_whitespace().next()?.parse().ok() };
    match (ticks(&o[4]), ticks(&o[5])) {
        (Some(a), Some(b)) => r.check(
            &format!("timer rate ({} ticks in ~5 s)", b - a),
            (350..=800).contains(&(b - a)),
        ),
        _ => r.check("timer rate", false),
    }

    // command history with the arrow keys (ESC [ A is Up, ESC [ B is Down)
    let o = r.boot(
        vec![],
        steps![
            "echo first",
            "echo second",
            b"\x1b[A",
            b"\x1b[A\x1b[A",
            b"\x1b[A\x1b[A\x1b[B\x1b[B"
        ],
    );
    r.check("Up recalls the last command", o[2].matches("second").count() == 2);
    r.check("Up twice recalls an older one", o[3].matches("first").count() == 2);
    r.check(
        "Down returns to an empty line",
        !o[4].contains("\nfirst\n") && !o[4].contains("\nsecond\n"),
    );

    let o = r.boot(vec![], steps!["date"]);
    r.check(
        "date shows the clock",
        find_utc(&o[0]).map(|t| (t - now_secs()).abs() < 600.0).unwrap_or(false),
    );

    // UTF-8 on the serial line: echo of the typed line and the output of echo
    let text = "€ éà ΔЖ 中文 é \u{1F600}";
    let o = r.boot(
        vec![],
        steps![
            format!("echo {text}"),
            b"echo a\xffb\xe2\x82", // invalid byte, truncated sequence before Enter
            b"echo \xc0\xaf/\xed\xa0\x80/\xf4\x90\x80\x80", // overlong, surrogate, too large
            "echo x中\x7f\x7fy",
            "echo xé\x7fy",
            format!("echo {}.", "中".repeat(90)),
            "echo ok"
        ],
    );
    r.check("UTF-8 echo", o[0].matches(text).count() == 2);
    r.check("invalid UTF-8 shows U+FFFD", o[1].contains("\na\u{FFFD}b\u{FFFD}\n"));
    r.check(
        "overlong, surrogate and too large are rejected",
        o[2].contains(&format!(
            "\n{}/{}/{}\n",
            "\u{FFFD}".repeat(2),
            "\u{FFFD}".repeat(3),
            "\u{FFFD}".repeat(4)
        )),
    );
    // DEL removes the wide character (two columns), the next one the space or x before it
    r.check(
        "backspace over a wide character",
        o[3].contains(&format!("x中{}y\ny\n", "\x08 \x08".repeat(3))),
    );
    r.check("backspace over a combining mark", o[4].contains("xé\x08 \x08y\nxy\n"));
    r.check(
        "long line of wide characters",
        o[5].contains(&format!("\n{}.\n", "中".repeat(90))),
    );
    r.check("console alive after Unicode", o[6].contains("\nok\n"));

    let qo = r.boot(
        vec![],
        steps!["set X=5", "echo '$X' \"a  b\" 'c d'", "echo 'x|y' | wc", "echo $X"],
    );
    r.check(
        "shell: single quotes keep $X and | as text",
        qo[1].contains("$X a  b c d")
            && qo[2].contains("1 lines, 1 words, 4 bytes")
            && qo[3].split('\n').nth(1) == Some("5"),
    );
}

pub fn g_shell_pipes(r: &mut R) {
    let op = r.boot(
        r.u(),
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
            "cmp hello.txt demo.elf"
        ],
    );
    r.check(
        "redirect: > and >> write files",
        op[2].contains("hello") && op[2].contains("hello"),
    );
    r.check("pipe: cat | wc", op[4].contains("2 lines, 2 words"));
    r.check(
        "pipe: ls | grep",
        op[5].contains("DEMO.ELF") && !op[5].contains("MUSL.ELF"),
    );
    r.check("pipe: ls | sort -r | head -2", op[6].matches('\n').count() == 3);
    r.check("quotes protect | and >", op[7].contains("a|b > c"));
    r.check(
        "pipe into a non-filter is refused",
        op[8].contains("cannot read from a pipe"),
    );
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
}

pub fn g_smp(r: &mut R) {
    let o = r.boot(vec![], steps!["cpus", "threadtest"]);
    r.check("four CPUs started", o[0].contains("CPU 3: APIC id 3"));
    r.check(
        "threads on all CPUs",
        o[1].contains("threadtest: OK") && o[1].contains("4 CPU(s) used"),
    );
}

pub fn g_smp16(r: &mut R) {
    let om = r.boot(
        sv!["-smp", "16", "-m", "16384"],
        steps!["mem", "cpus", "memtest", "threadtest"],
    );
    r.check(
        "16 CPUs and 16 GiB are used",
        om[0].contains("free of 16")
            && om[1].contains("CPU 15: APIC id 15")
            && om[2].contains("memtest: OK")
            && om[3].contains("16 CPU(s) used"),
    );
}

pub fn g_crypto(r: &mut R) {
    let o = r.boot(vec![], steps!["selftest"]);
    r.check(
        "checksum, compression and TLS crypto selftest",
        o[0].contains("selftest: 56 of 56 passed"),
    );
}
