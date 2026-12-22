//! clock: date, time zones, locale, settings, keyboard layouts and DerpScript

use super::*;

/// The test scripts (name on the stick, text); `examples/hello.ds` and friends are added from the repository.
pub const SCRIPTS: &[(&str, &str)] = &[
    (
        "T.DS",
        "# variables, conditions, loops, exit code\n@trace off\nset NAME=world\necho hi $NAME $1 $2 n=$#\n\
         if test $NAME = world\n  echo branch-yes\nelse\n  echo branch-no\nend\n\
         repeat 3 i\n  echo round-$i\nend\n\
         if test $# -gt 5\n  echo many\nelse\n  echo few\nend\nexit 3\n",
    ),
    ("F.DS", "@trace off\necho before\nnosuchcommand\necho after-should-not-print\n"),
    ("I.DS", "@trace off\n-nosuchcommand\necho after-ok $?\n-false\necho second $?\ntrue\necho third $?\n"),
    ("L.DS", "@trace off\nrepeat 1000000\n  true\nend\necho never\n"),
    ("E.DS", "echo x-should-not-print\nif true\n  echo y\n"),
    ("H.DS", "echo shown\n@echo hidden\n"),
    ("N.DS", "@trace off\nset A=outer\nsource M.DS inner\necho $A $1\n"),
    ("B1.DS", "echo x-should-not-print\nbreak\n"),
    (
        "B2.DS",
        "@trace off\nfor i in a b c\n  for j in 1 2\n    if test $j = 2\n      continue\n    end\n    echo $i$j\n  end\nend\nwhile false\n  echo never\nend\nfor e in\n  echo never\nend\necho done $?\n",
    ),
    (
        "C1.DS",
        "@trace off\nset V=abcdef\necho ${#V} ${V:2:3} ${V:-x} ${U:-dflt} ${U:=set-now} $U ${V//c/XY} ${V:4} ${V: -2}\n\
         set A=$(echo hello  world)\necho [$A] $(echo $(echo nested))\necho '$(echo no)'\n\
         set P=1\nset Q=$(( P = 40 + 2 ))\necho $P $Q $(( P++ )) $P $(( P -= 2 )) $(( 5 == 5 ))\n\
         function f\n  local V=in\n  g\n  echo f-sees $V\nend\nfunction g\n  set V=changed\nend\nf\necho after $V\n",
    ),
    (
        "C2.DS",
        "@trace off\ncase abc in\n  x*)\n    echo wrong\n    ;;\n  a?c|zzz)\n    echo matched\n    ;;\n  *)\n    echo wrong2\n    ;;\nend\n\
         case nothing in\n  a)\n    echo wrong\n    ;;\nend\necho none $?\n\
         if false\n  echo no\nelif false\n  echo no\nelse if true\n  echo elif-ok\nelse\n  echo no\nend\n\
         echo $(echo c b a | rev)x\n",
    ),
    (
        "C3.DS",
        "@trace off\n-echo ${V:}\n-echo ${V:x:y} never\n-set L=$(echo \"a>b\")\n-echo L=[$L]\n-local Z=1\necho st=$?\n",
    ),
    ("M.DS", "set A=$1\necho in-source $1\n"),
];

/// A small stick (scripts.img) with the test scripts and the examples of the repository's examples folder.
pub fn make_script_disk(root: &Path, tmp: &Path, work: &Path, musl: &Path) {
    let mut args: Vec<String> = vec![s_(&work.join("scripts.img")), format!("MUSL.ELF={}", musl.display())];
    for (name, text) in SCRIPTS.iter().chain(super::clock_scripts::MORE_SCRIPTS) {
        let path = work.join(name.to_ascii_lowercase());
        let _ = fs::write(&path, text);
        args.push(format!("{name}={}", path.display()));
    }
    for example in ["hello", "count", "sysinfo", "checks", "math", "loops", "flow"] {
        let path = root.join("examples").join(format!("{example}.ds"));
        args.push(format!("{}.DS={}", example.to_ascii_uppercase(), path.display()));
    }
    let exe = std::env::current_exe().unwrap_or_else(|_| fatal("cannot find derptool itself"));
    let _ = fs::remove_file(work.join("scripts.img"));
    let out = command(&exe, tmp).arg("mkdisk").args(&args).output().unwrap_or_else(|e| fatal(&format!("mkdisk: {e}")));
    if !out.status.success() {
        fatal(&format!("mkdisk (scripts) failed: {}", String::from_utf8_lossy(&out.stderr)));
    }
}

pub fn clock_steps() -> Vec<Step> {
    steps![
        "tz", // right after boot, with no settings file: the default zone
        "tz set UTC",
        "date -s \"2026-03-29 00:59:30\"",
        "date +%F_%T_%Z_%z",
        "tz set Europe/Berlin",
        "date +%T_%Z_%z",
        "date -u -s \"2026-03-29 01:00:05\"",
        "date +%T_%Z_%z",
        "tz set Asia/Kolkata",
        "date +%T_%Z_%z",
        "date -u -s \"2026-01-15 12:00:00\"",
        "tz set Australia/Sydney",
        "date +%T_%Z_%z",
        "tz set America/New_York",
        "date +%T_%Z_%z",
        "date -u -s \"2026-07-01 12:00:00\"",
        "date +%T_%Z_%z",
        "tz set Australia/Sydney",
        "date +%T_%Z_%z",
        "tz set Nowhere/Land",
        "echo status $?",
        "date -s garbage",
        "echo status $?",
        "tz list Berl",
        "tz set Berlin",
        "date -u +\"%F %T UTC\"",
        "date +%s",
        "timedatectl",
        "uptime",
        "tz rtc local",
        "date -s \"2026-12-24 18:30:00\"",
        "date -u +%T",
        "tz rtc utc",
        "tz set UTC",
        // 34: daylight saving switch (the fixed date is in summer)
        "tz set Europe/Berlin",
        "date -u -s \"2026-07-01 12:00:00\"",
        "tz",
        "tz dst off",
        "date +%T_%Z_%z",
        "tz dst on",
        "date +%T_%Z_%z",
        "tz dst maybe",
        "tz list Berlin",
        "tz set UTC",
        // 44: names of days and months in the language of the settings (a Monday in March)
        "date -u -s \"2026-03-02 10:00:00\"",
        "locale language de",
        "date +%A_%a_%B_%b",
        "cal 3 2026",
        "locale language en",
        "date +%A_%b",
        "cal 2 2026",
    ]
}

pub fn settings_steps() -> Vec<Step> {
    steps![
        "mount d0p1 -w",
        "locale set en_US",
        "locale format numbers de_DE",
        "locale hours 12",
        "settings set clock.seconds yes",
        "settings set clock.seconds maybe",
        "settings",
        "settings save out.cfg",
        "locale set fr_FR",
        "locale hours 24",
        "settings load out.cfg",
        "locale",
        "locale set xx_XX",
        "echo garbage garbage > bad.cfg",
        "settings load bad.cfg",
        "kbd list",
        "kbd set nosuch",
        "kbd set fr",
        "kbd next",
        "kbd enable us",
        "kbd next",
        "kbd set de",
        "settings save",
        "ntp sync nosuch.invalid",
        // 24: the settings commands
        "settings get",
        "settings get Keyboard",
        "settings get DateTime Timezone",
        "settings set DateTime.Timezone Mars/Base",
        "settings set ntp.servers a.example,b.example",
        "settings get TimeServers",
        "settings reset",
        "settings get DstAuto",
        "settings list",
        "settings path",
        // 34: a file edited by hand, with comments and a bad line
        "write c.cfg # my note\\n[datetime]\\ntimezone = Asia/Kolkata\\nDstAuto = maybe\\n[Clock]\\nshowseconds = on\\n",
        "settings load c.cfg",
        "settings get Timezone",
        "settings get ShowSeconds",
        "ntp",
        // 39: the usual esp is FAT16 and read only: saving must say so
        "umount",
        "settings save"
    ]
}

pub fn script_steps() -> Vec<Step> {
    steps![
        "mount d0p1",
        "ds T.DS a b",
        "echo exit=$?",
        "ds F.DS",
        "echo exit=$?",
        "ds I.DS",
        "ds -n 2000 L.DS",
        "ds E.DS",
        "ds H.DS",
        "./T.DS x",
        "run t.ds",
        "ds N.DS",
        "ds nothing.ds",
        "ds hello.ds Anna",
        "ds hello.ds",
        "ds count.ds",
        "ds -q checks.ds hello.ds",
        "ds checks.ds nothing.txt",
        "ds checks.ds",
        "echo exit=$?",
        "ds sysinfo.ds",
        "test 5 -lt 7",
        "echo lt=$?",
        "test abc = abd",
        "echo eq=$?",
        "test -d /",
        "echo dir=$?",
        "[ -f nothing ]",
        "echo f=$?",
        "ds math.ds 6",
        "echo exit=$?",
        "echo $(( 2 + 3 * 4 )) $(( (7 - 9) * 0x10 ))",
        "echo $(( 1 / 0 )) never",
        "echo st=$?",
        "ds loops.ds",
        "ds B1.DS",
        "ds B2.DS",
        "ds -q flow.ds",
        "ds C1.DS",
        "ds C2.DS",
        "ds C3.DS",
        "ds C4.DS",
        "ds C5.DS",
        "ds C6.DS",
        "ds C7.DS",
        "ds C8.DS",
        "ds C9.DS",
        "ds C10.DS",
        // 48: lists, conditions, statements
        "ds D1.DS \"a b\" c '' \"d|e\"",
        "ds D2.DS",
        "ds D3.DS",
        // 51: $( ) at the prompt
        "echo [$(echo hi there)] $(( 1 + 1 )) '$(echo raw)'",
        "echo never $(ls /nosuchfolder | grep x) $(echo \"a|b\")",
        "echo st=$?",
        // 54: programs in the background, scripts of other systems
        "run musl.elf sleep 2 &",
        "wait",
        "ps",
        "run musl.elf size nothing &",
        "wait %2",
        "echo w=$?",
        "wait %9",
        "run I.SH",
        "run J.SH",
        "run K.SH",
        // 64: what `set -u` and a trap inside $( ) do ends with the line
        "echo a$(set -u)b $(trap 'echo left' EXIT)c",
        "echo u=[$nosuchvar]",
    ]
}
