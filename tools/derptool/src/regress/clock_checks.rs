//! clock_checks: the groups time-script and keyboard (steps and scripts are in clock.rs)

use super::*;

/// One boot with a stick that holds the test scripts and the examples of the repository's examples folder.
pub fn g_time_script(r: &mut R) {
    let mut p = Plan::default();
    let clock = p.add(clock_steps());
    let settings = p.add(settings_steps());
    let script = p.add(script_steps());
    let stick = r.work.join("scripts.img");
    let _ = fs::copy(r.udisk.with_file_name("scripts.img"), &stick);
    let all = r.boot(r.ide("scripts.img", false), p.steps);
    clock_checks(r, &all.seg(clock));
    settings_checks(r, &all.seg(settings));
    script_checks(r, &all.seg(script));
}

fn clock_checks(r: &mut R, o: &Outs) {
    r.check("date: set and read back", o[2].contains("00:59:30 UTC") && o[2].contains("29 Mar 2026"));
    r.check("date: the set time counts on", o[3].contains("2026-03-29_00:59:") && o[3].contains("_UTC_+0000"));
    r.check("tz: Europe/Berlin is the zone right after boot", o[0].contains("Europe/Berlin"));
    r.check("tz: Berlin is CET (+0100) before the change", o[5].contains("01:59:") && o[5].contains("_CET_+0100"));
    r.check(
        "tz: Berlin switches to CEST (+0200) at 01:00 UTC",
        o[7].contains("03:00:") && o[7].contains("_CEST_+0200"),
    );
    r.check("tz: Kolkata is +0530", o[9].contains("06:30:") && o[9].contains("_IST_+0530"));
    r.check(
        "tz: Sydney in daylight saving time in January, New York not",
        o[12].contains("23:00:")
            && o[12].contains("_AEDT_+1100")
            && o[14].contains("07:00:")
            && o[14].contains("_EST_-0500"),
    );
    r.check(
        "tz: New York in daylight saving time in July, Sydney not",
        o[16].contains("08:00:")
            && o[16].contains("_EDT_-0400")
            && o[18].contains("22:00:")
            && o[18].contains("_AEST_+1000"),
    );
    r.check(
        "tz and date: unknown zone and bad date fail with status 1",
        o[19].contains("unknown zone")
            && o[20].contains("status 1")
            && o[21].contains("date:")
            && o[22].contains("status 1"),
    );
    r.check("tz list and set by city name", o[23].contains("Europe/Berlin") && o[24].contains("Europe/Berlin"));
    r.check("date -u +FORMAT shows the clock", find_utc(&o[25]).is_some());
    r.check(
        "date +%s is a Unix time",
        o[26].lines().filter_map(|l| l.trim().parse::<i64>().ok()).any(|t| t > 1_700_000_000),
    );
    r.check(
        "timedatectl shows zone and times",
        has_all(&o[27], &["Local time", "Universal time", "Time zone: Europe/Berlin"]),
    );
    r.check("uptime shows ticks", o[28].contains(" up ") && o[28].contains("ticks"));
    r.check("RTC in local time keeps the same instant", o[30].contains("18:30:") && o[31].contains("17:30:"));
    r.check(
        "tz status: label, offset and daylight saving",
        has_all(&o[36], &["(UTC+01:00) Berlin", "+02:00 (CEST)", "automatic, in force now"]),
    );
    r.check(
        "tz dst off uses the standard offset in summer, on restores it",
        o[37].contains("off (standard offset all year)")
            && o[38].contains("13:00:")
            && o[38].contains("_CET_+0100")
            && o[40].contains("14:00:")
            && o[40].contains("_CEST_+0200")
            && o[41].contains("usage: tz dst"),
    );
    r.check("tz list shows the Windows style label", o[42].contains("(UTC+01:00) Berlin"));
    r.check(
        "locale language de: German day and month names in date and cal (#22)",
        o[46].contains("Montag_Mo_März_Mär") && o[47].contains("März 2026") && has_all(&o[47], &["Mo", "Di", "31"]),
    );
    r.check(
        "locale language en: English names again, cal of a short month",
        o[49].contains("Monday_Mar")
            && o[50].contains("February 2026")
            && o[50].contains("28")
            && !o[50].contains("29"),
    );
}

fn settings_checks(r: &mut R, o: &Outs) {
    r.check("locale: the region sets the formats", o[1].contains("1,234,567.89") && o[1].contains("$1,234,567.89"));
    r.check(
        "settings: keys are listed, bad values refused",
        has_all(&o[6], &["[Region]", "Region = en_US", "Numbers = de_DE", "Hour24 = no", "ShowSeconds = yes"])
            && o[5].contains("invalid value for clock.seconds; allowed: yes or no"),
    );
    r.check(
        "settings: save and load a file restores them",
        o[7].contains("saved to out.cfg")
            && o[10].contains("0 ignored")
            && o[11].contains("en_US")
            && o[11].contains("numbers   de_DE (own)")
            && o[11].contains("1.234.567,89 "),
    );
    r.check("locale: an unknown region is refused", o[12].contains("unknown region"));
    r.check("settings: a garbage file changes nothing", o[14].contains("0 lines used"));
    r.check("kbd list names the layouts", has_all(&o[15], &["us-intl", "pt-br", "dvorak", "colemak", "ru  "]));
    r.check(
        "kbd: unknown layout refused, set, enable and next",
        o[16].contains("no such layout")
            && o[17].contains("fr (FR)")
            && o[18].contains("de (DE)")
            && o[20].contains("fr (FR)"),
    );
    r.check("settings save does not touch a mounted volume", o[22].contains("umount"));
    r.check("ntp: no network is reported", o[23].contains("ntp: no network card"));
    r.check(
        "settings get: a table with category, key, value and source",
        has_all(&o[24], &["Category", "Source", "TimeServers", "ShowSeconds", "file", "changed-not-saved"])
            && o[24].lines().all(|l| l.chars().count() <= 80)
            && o[25].contains("SwitchShortcut")
            && !o[25].contains("Timezone")
            && o[26].contains("UTC"),
    );
    r.check(
        "settings set by Category.Key and alias, bad values name the allowed ones, reset",
        o[27].contains("allowed: a zone name")
            && o[29].contains("a.example,b.example")
            && o[31].contains("yes")
            && has_all(&o[32], &["DateTime.TimeServers = ", "up to 4"])
            && o[33].contains("derpos.conf"),
    );
    r.check(
        "settings: a hand edited file applies, the bad line is reported with its number",
        o[35].contains("2 lines used, 1 ignored")
            && o[35].contains("line 4: invalid value (DstAuto)")
            && o[36].contains("Asia/Kolkata")
            && o[37].contains("yes"),
    );
    r.check(
        "settings: saving to a boot partition that cannot be written is explained",
        has_all(&o[40], &["not saved", "the partition the kernel was started from", "lost at reboot"]),
    );
    r.check(
        "ntp: status without a network",
        o[38].contains("automatic time: on") && o[38].contains("time.cloudflare.com"),
    );
}

fn script_checks(r: &mut R, o: &Outs) {
    r.check(
        "ds: variables, arguments, if/else, repeat",
        has_all(&o[1], &["hi world a b n=2", "branch-yes", "round-1", "round-2", "round-3", "few"])
            && !o[1].contains("branch-no"),
    );
    r.check("ds: exit sets $?", o[2].contains("exit=3"));
    r.check(
        "ds: a failing command stops the script",
        o[3].contains("before")
            && o[3].contains("line 3 failed")
            && !o[3].contains("after-should")
            && o[4].contains("exit=1"),
    );
    r.check("ds: a - line may fail, $? shows it", has_all(&o[5], &["after-ok 1", "second 1", "third 0"]));
    r.check(
        "ds: the step limit stops a long loop",
        o[6].contains("stopped after 2000 steps") && !o[6].contains("never"),
    );
    r.check(
        "ds: a missing end is found before anything runs",
        o[7].contains("line 2: if without end") && !o[7].contains("x-should"),
    );
    r.check(
        "ds: commands are shown, @ hides one",
        o[8].contains("> echo shown") && !o[8].contains("> echo hidden") && o[8].contains("\nhidden"),
    );
    r.check(
        "scripts run as ./name.ds and run name.ds",
        o[9].contains("hi world x n=1") && o[10].contains("hi world n=0"),
    );
    r.check("source: takes arguments", o[11].contains("in-source inner"));
    r.check("ds: a missing file is reported", o[12].contains("nothing.ds"));
    r.check(
        "example scripts hello, count, checks and sysinfo",
        o[13].contains("Hello, Anna!")
            && o[14].contains("Hello, world!")
            && o[15].contains("liftoff")
            && o[16].contains("is a file")
            && o[17].contains("is not a file")
            && o[18].contains("usage: ds checks.ds")
            && o[19].contains("exit=2")
            && o[20].contains("== end =="),
    );
    r.check(
        "test: numbers, strings, files",
        o[22].contains("lt=0") && o[24].contains("eq=1") && o[26].contains("dir=0") && o[28].contains("f=1"),
    );
    r.check(
        "DerpScript functions: arguments, recursion, return codes, arithmetic in repeat",
        has_all(&o[29], &["6 squared is 36", "6! = 720", "sum 1..10 = 55", "fails gave 3", "after math.ds 6"])
            && o[30].contains("exit=0"),
    );
    r.check(
        "$(( )): precedence, hex, negative; division by zero stops the line",
        o[31].contains("14 -32")
            && o[32].contains("arithmetic: division by zero")
            && !o[32].lines().any(|l| l.trim() == "never")
            && o[33].contains("st=1"),
    );
    r.check(
        "DerpScript loops: for, while, break and continue",
        has_all(
            &o[34],
            &["fruit: apple", "fruit: red pear", "fruit: plum", "n=1", "n=2", "n=4", "n=5", "stopped at 6"],
        ) && !o[34].contains("n=3")
            && !o[34].contains("n=6")
            && o[35].contains("break outside of a loop")
            && !o[35].contains("x-should")
            && has_all(&o[36], &["a1", "b1", "c1", "done 0"])
            && !o[36].contains("a2")
            && !o[36].contains("never"),
    );
    r.check(
        "DerpScript flow.ds: elif, case, ${} forms, local, assignments, $(command)",
        has_all(
            &o[37],
            &["-5 is negative", "0 is zero", "7 is small", "99 is big", "notes.txt: text", "photo.png: picture"],
        ) && has_all(
            &o[37],
            &[
                "song.mp3: other",
                "README: capitalised",
                "derpscript.ds has 13 characters, base derpscript",
                "derpOS.ds",
                "<two words>",
                "list and pattern fit",
            ],
        ) && has_all(&o[37], &["fallback set", "inside X=101", "outside X=7", "tick 1", "tick 3", "12 24 23"])
            && !o[37].contains("tick 4"),
    );
    r.check(
        "DerpScript strings: ${} substring, default, replace; $(command); arithmetic assignment; local",
        has_all(&o[38], &["6 cde abcdef dflt set-now set-now abXYdef ef ef", "[hello world] nested", "$(echo no)"])
            && has_all(&o[38], &["42 42 42 43 41 1", "f-sees changed", "after abcdef"]),
    );
    r.check(
        "DerpScript case and elif; a pipe inside $( ) works",
        has_all(&o[39], &["matched", "none 0", "elif-ok", "a b cx"]) && !o[39].contains("wrong"),
    );
    r.check(
        "DerpScript bad input: bad substitution, output with a redirect, local outside a function",
        has_all(&o[40], &["bad substitution", "command substitution", "local: only inside a function", "st=1", "L=[]"])
            && !o[40].contains("never"),
    );
    r.check(
        "DerpScript ${V#pat} ${V%pat}, here-documents and here-strings, arrays",
        has_all(&o[41], &["b/file.tar.gz file.tar.gz a/b/file.tar a/b/file a/b/file.tar.gz /b/file.tar.gz"])
            && has_all(
                &o[41],
                &["hello Derp don't", "  indented", "raw $NAME", "apple", "pear", "lit $NAME", "is Derp"],
            )
            && has_all(&o[41], &["3 two words one two words three", "5 [] five 9", "three x", "[] 0"]),
    );
    r.check(
        "DerpScript trap EXIT and ERR, set +e, [[ ]] patterns, set -u",
        has_all(&o[42], &["continued 1", "m2 1", "m1 0", "unbound variable", "after-unset 1", "[]", "err-seen"])
            && has_all(&o[42], &["bye 1", "line 17 failed"])
            && !o[42].contains("never"),
    );
    r.check(
        "DerpScript: an unfinished here-document or one in a condition is found before anything runs",
        o[43].contains("has no end line")
            && o[45].contains("goes on a plain command line")
            && !o[43].contains("x-should")
            && !o[45].contains("x-should"),
    );
    r.check(
        "DerpScript: bad array index, here-string to a non-filter, bad trap, cuts that do not match",
        has_all(&o[44], &["not 0..64", "cannot read from a pipe", "usage: trap", "abc-abc-ab", "ok-end"]),
    );
    r.check(
        "DerpScript: ERR trap (not for an ignored failure), exit in it, empty word in [[ ]], quoted pattern",
        has_all(&o[46], &["e1 1", "e2 0", "q1 1", "q2 0", "q3 1", "q4 0", "q5 1"])
            && o[46].contains("line 17 failed") == false
            && o[46]
                .split_once("after-ignored")
                .is_some_and(|(a, b)| !a.contains("err-trap") && b.contains("err-trap"))
            && !o[46].contains("never")
            && o[46].matches("once-told").count() == 1,
    );
    r.check(
        "DerpScript: a here-string in a condition is refused before anything runs",
        o[47].contains("goes on a plain command line") && !o[47].contains("x-should"),
    );
    list_checks(r, o);
}

fn list_checks(r: &mut R, o: &Outs) {
    r.check(
        "DerpScript $@ and ${A[@]}: elements with spaces stay whole, shift, more than nine arguments",
        has_all(&o[48], &["n=3 1=[a b] 2=[c]", "n=4 1=[a b] 2=[c]", "n=4 1=[prea b] 2=[c]"])
            && has_all(&o[48], &["item [a b]", "item [c]", "item []", "item [d|e]"])
            && has_all(&o[48], &["el [one]", "el [two words]", "el [it's]", "5 two words", "len 18"])
            && has_all(&o[48], &["n=0 1=[] 2=[]", "twelfth zz of 12", "after [] it's a b", "doc one two words it's"])
            && has_all(&o[48], &["left 3 c", "left 1 d|e", "st=1"]),
    );
    r.check(
        "DerpScript [[ ]]: && and ||, ! and parentheses, quoted characters inside a [...] class",
        has_all(&o[49], &["r1=0", "r2=1", "r3=0", "r4=1", "r5=1", "r6=0", "r7=1", "r8=0", "r9=0", "r10=2"]),
    );
    r.check(
        "DerpScript $(( )) as a statement and as a condition",
        has_all(&o[50], &["X=5", "big", "N=5 X=-1", "division by zero", "failed (status 1)"])
            && !o[50].contains("never"),
    );
    r.check(
        "$(command) at the prompt; output with a pipe character is refused",
        o[51].contains("[hi there] 2 $(echo raw)")
            && o[52].contains("command substitution")
            && !o[52].lines().any(|l| l.trim().starts_with("never"))
            && o[53].contains("st=1"),
    );
    r.check(
        "wait: all background programs, one with its exit code, an unknown number",
        o[56].contains("done (0)")
            && !o[56].contains("running")
            && o[59].contains("w=0")
            && o[60].contains("no such program"),
    );
    r.check(
        "run: a script with a #! line starts its interpreter, a missing one is explained",
        has_all(&o[61], &["I.SH is", "bytes"])
            && o[62].contains("/nothing/sh: the interpreter")
            && o[63].contains("without a #! line"),
    );
    r.check(
        "$( ) at the prompt: set -u ends with the line, its EXIT trap runs",
        has_all(&o[64], &["left", "ab c"]) && o[65].contains("u=[]"),
    );
}

/// Keys sent through the QEMU monitor go through the PS/2 path and the layout tables.
pub fn g_keyboard(r: &mut R) {
    let (ok, out) = r.gui(
        "kbd",
        None,
        &[
            "cmd:kbd set de",
            "key:y",
            "key:x",
            "key:ret",
            "expect:unknown command: zx",
            "key:alt_r-q",
            "key:ret",
            "expect:unknown command: @",
            "key:equal",
            "key:e",
            "key:ret",
            "expect:unknown command: \u{e9}",
            "wait:1",
            "cmd:kbd set us",
            "key:y",
            "key:ret",
            "expect:unknown command: y",
            "wait:1",
            "cmd:kbd set fr",
            "key:q",
            "key:w",
            "key:ret",
            "expect:unknown command: az",
            "wait:1",
            "cmd:kbd enable de",
            "cmd:kbd set us",
            "key:alt-shift",
            "wait:1",
            "cmd:kbd",
            "key:a",
            "key:ret",
            "expect:unknown command: a (",
        ],
    );
    r.check("keyboard: de swaps y and z, AltGr+q is @, a dead key makes \u{e9}", ok);
    r.check("keyboard: the layout switches with Alt+Shift", ok && out.contains("keyboard layout: de (DE, German)"));
}
