//! highlight: colored output (docs/highlight.md). Colors are only on the screen, so the checks count pixels of a
//! class's color in screenshots (`screen:<name>:<size>:<color>:0` prints the count): `ls` on the screen shows the
//! directory color, `ls | cat` and NO_COLOR and `Display.Colors no` do not; a `grep` match is colored, not in a
//! pipe; `less` colors a DerpScript string; the command line colors an unknown command and a string. What `>`
//! writes into a file is the plain text, without escape or private use bytes.

use super::*;

const SIZE: &str = "1280x800";
const DIRECTORY: &str = "5555FF";
const MATCH: &str = "FF5555";
const STRING: &str = "FF55FF";

/// The pixel count a `screen:` step printed for `name` (None: the step did not run).
fn pixels(out: &str, name: &str) -> Option<usize> {
    let line = out.lines().find(|l| l.starts_with(&format!("screen {name}: ")))?;
    line.split(", ").nth(1)?.split(' ').next()?.parse().ok()
}

fn shot(name: &str, color: &str) -> String {
    format!("screen:{name}:{SIZE}:{color}:0")
}

pub fn g_highlight(r: &mut R) {
    let steps: Vec<String> = vec![
        "cmd:mount d0p1 -w".into(),
        "cmd:mkdir sub".into(),
        "cmd:write t.ds echo \"a string in a script\" -n\\n".into(),
        "cmd:clear".into(),
        "cmd:ls".into(),
        shot("ls", DIRECTORY),
        "cmd:clear".into(),
        "cmd:ls | cat".into(),
        shot("pipe", DIRECTORY),
        "cmd:ls > o.txt".into(),
        "cmd:peek o.txt 0 128".into(),
        "cmd:clear".into(),
        "cmd:ls | grep sub".into(),
        shot("grep", MATCH),
        "cmd:clear".into(),
        "cmd:ls | grep sub | cat".into(),
        shot("grepcat", MATCH),
        "type:less t.ds".into(),
        "expect:lines 1-".into(),
        shot("less", STRING),
        "key:q".into(),
        "wait:1".into(),
        "cmd:clear".into(),
        "type:nosuchcmd \"quoted\"".into(),
        "wait:1".into(),
        shot("unknown", MATCH),
        shot("quoted", STRING),
        "key:ret".into(),
        "cmd:set NO_COLOR=1".into(),
        "cmd:clear".into(),
        "cmd:ls".into(),
        shot("nocolor", DIRECTORY),
        "cmd:unset NO_COLOR".into(),
        "cmd:settings set colors no".into(),
        "cmd:clear".into(),
        "cmd:ls".into(),
        shot("off", DIRECTORY),
        "cmd:settings set Display.ColorTheme high-contrast".into(),
        "cmd:settings set colors yes".into(),
        "cmd:settings get Display.ColorTheme".into(),
    ];
    let steps: Vec<&str> = steps.iter().map(String::as_str).collect();
    let (ok, out) = r.gui("hl", None, &steps);
    let count = |name: &str| pixels(&out, name).unwrap_or(usize::MAX);
    let some = |name: &str| (30..usize::MAX).contains(&count(name));
    r.check(
        "highlight: ls colors a directory on the screen, not through a pipe",
        ok && some("ls") && count("pipe") == 0,
    );
    let dump: String = out.lines().filter(|l| l.starts_with("000000")).collect::<Vec<_>>().join("\n");
    r.check(
        "highlight: ls > file writes plain text (no escape or private use bytes)",
        dump.contains("73 75 62 0a") && !dump.contains(" 1b ") && !dump.contains(" ee "),
    );
    r.check(
        "highlight: grep colors its match on the screen, not through a pipe",
        some("grep") && count("grepcat") == 0,
    );
    r.check("highlight: less colors the string of a DerpScript", some("less"));
    r.check("highlight: the command line colors an unknown command and a string", some("unknown") && some("quoted"));
    r.check(
        "highlight: NO_COLOR and Display.Colors no turn the colors off",
        count("nocolor") == 0 && count("off") == 0 && out.contains("high-contrast"),
    );
}
