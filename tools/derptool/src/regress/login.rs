//! login: the DerpOS login (accounts on the boot volume, the gate in front of mount, run, scripts, the desktop)

use super::*;

const PW: &str = "hunter22";
const PW2: &str = "newpass99";
const BOB: &str = "bobsecret";
const REFUSED: &str = "login required: login <name>";

pub const LOGIN: &str = "Password: ";
pub const NEW: &str = "New password: ";
pub const AGAIN: &str = "Again: ";
pub const CURRENT: &str = "Current password: ";

/// Steps with the index of their output, so that the checks need no counting by hand.
#[derive(Default)]
pub struct Steps {
    pub list: Vec<Step>,
    outputs: usize,
}

impl Steps {
    /// A command line; returns the index of its output.
    pub fn c(&mut self, line: &str) -> usize {
        self.list.push(Step::from(line));
        self.outputs += 1;
        self.outputs - 1
    }

    /// A command that asks for passwords. They are not echoed, so the driver cannot wait for an echo: it types the
    /// answers after the prompts and waits for the next prompt. What the command printed is added to the output
    /// of the NEXT `c`, whose index is returned.
    pub fn typed(&mut self, line: &str, answers: &[(&'static str, &str)]) -> usize {
        self.list.push(Step::N(format!("{line}\r").into_bytes()));
        for (mark, text) in answers {
            self.list.push(Step::A(mark, 20.0));
            self.list.push(Step::N(format!("{text}\r").into_bytes()));
        }
        self.list.push(Step::U("derp> ", 30.0));
        self.outputs
    }

    /// `typed`, followed by `whoami`; returns the index of that output (it holds both).
    pub fn login(&mut self, name: &str, password: &str) -> usize {
        let at = self.typed(&format!("login {name}"), &[(LOGIN, password)]);
        self.c("whoami");
        at
    }
}

/// The kernel keeps `derpos.users` on the partition it was booted from. QEMU's boot folder is FAT16 and read only, so
/// no account can be made there; the later boots start from a FAT32 stick that stays attached for two in a row.
pub fn g_login(r: &mut R) {
    // 1. nowhere to keep an account: it is refused, the system stays open
    let mut s = Steps::default();
    let add = s.typed("user add zed", &[(NEW, PW), (AGAIN, PW)]);
    s.c("whoami");
    let mount = s.c("mount d0p1");
    let o = r.boot(r.u(), s.list);
    r.check(
        "login: an account is refused when the boot volume cannot be written, the system stays open",
        o[add].contains("cannot be written") && o[add].contains("no login") && o[mount].contains("mounted d0p1"),
    );

    // 2. booted from a writable stick (it has a settings file, so the desktop does not open its first setup)
    let kept = r.boot_stick(
        "keep.img",
        "# login test
",
    );
    let mut disks = r.u();
    disks.extend(sv![
        "-drive",
        "format=raw,file=keep.img,if=none,id=d1",
        "-device",
        "ide-hd,drive=d1,bus=ide.2,bootindex=0"
    ]);
    let mut s = Steps::default();
    let open_mount = s.c("mount d0p1 -w");
    let busy = s.c("user add alice");
    s.c("echo mount d0p1 > S.DS");
    s.c("umount");
    let added = s.typed("user add alice", &[(NEW, PW), (AGAIN, PW)]);
    s.c("whoami");
    let gated: Vec<usize> = [
        "mount d0p1",
        "mount d0p1 -w",
        "ls",
        "run demo.elf",
        "ds S.DS",
        "./S.DS",
        "source S.DS",
        "gui",
        "date -s \"2030-01-01 00:00\"",
        "settings set clock.seconds yes",
        "settings save",
        "tz set UTC",
        "echo hi > x.txt",
        "help | grep mount",
        "ping 10.0.2.2",
        "user list",
        "passwd",
        "user del alice",
        "nosuchcommand",
    ]
    .iter()
    .map(|c| s.c(c))
    .collect();
    let status = s.c("echo status $?");
    let open: Vec<usize> = ["settings", "lsblk", "tz list Berlin", "date -u +%Y", "security", "whoami", "help", "cpus"]
        .map(|c| s.c(c))
        .to_vec();
    let wrong = s.typed("login alice", &[(LOGIN, "wrongpass")]);
    s.c("echo after-wrong");
    let soon = s.typed("login alice", &[(LOGIN, PW)]);
    s.c("whoami");
    s.c("sleep 2");
    let stranger = s.typed("login mallory", &[(LOGIN, PW)]);
    s.c("sleep 3");
    let good = s.login("alice", PW);
    let (mount_in, ls_in, cat_in) = (s.c("mount d0p1 -w"), s.c("ls"), s.c("cat S.DS"));
    let twice = s.typed("login alice", &[]);
    s.c("echo -");
    let list1 = s.c("user list");
    s.c("run musl.elf sleep 60 &");
    s.c("run winstd.exe clipboard set alicesclip");
    let logout = s.c("logout");
    s.c("sleep 2");
    let after: Vec<usize> = ["mount d0p1", "ls", "ds S.DS", "./S.DS", "echo hi > x.txt"].map(|c| s.c(c)).to_vec();
    let who_out = s.c("whoami");
    s.c("sleep 2");
    let back = s.login("alice", PW);
    s.c("mount d0p1");
    let pasted = s.c("run winstd.exe clipboard get");
    s.c("umount");
    let jobs_out = s.c("ps");
    let bob = s.typed("user add bob", &[(NEW, BOB), (AGAIN, BOB)]);
    let list2 = s.c("user list");
    let pw_bad = s.typed("passwd", &[(CURRENT, "nope")]);
    s.c("echo -");
    // a wrong current password delays the next try like a wrong login
    s.c("sleep 2");
    let pw_ok = s.typed("passwd", &[(CURRENT, PW), (NEW, PW2), (AGAIN, PW2)]);
    s.c("logout");
    s.c("sleep 2");
    let old = s.login("alice", PW);
    s.c("sleep 2");
    let new = s.login("alice", PW2);
    let selftest = s.c("selftest");
    // virtual consoles (#54): a login holds for its own console only; console 2 is typed on with PS/2 keys
    s.list.extend([Step::M("sendkey alt-f2".into()), Step::W(2.0)]);
    let vt_one = s.c("tty");
    s.list.extend(super::consoles::keys("login alice"));
    s.list.extend(super::consoles::keys(PW2));
    s.list.extend([Step::W(2.0), Step::M("sendkey alt-f1".into()), Step::W(1.0)]);
    s.c("logout");
    let vt_after = s.c("tty");
    let vt_refused = s.c("mount d0p1");
    let b1 = r.boot(disks.clone(), s.list);

    r.check("login: without an account everything works, mounting included", b1[open_mount].contains("mounted d0p1"));
    r.check("login: an account is not made while a volume is mounted", b1[busy].contains("umount"));
    r.check(
        "login: the first account turns the login on",
        b1[added].contains("user alice added") && b1[added].contains("not logged in"),
    );
    r.check(
        "login: mount (all forms), ls, run, scripts, gui, clock and settings changes, redirects, pipes, network are refused",
        gated.iter().all(|&i| b1[i].contains(REFUSED)),
    );
    r.check("login: a refused command has exit status 1", b1[status].contains("status 1"));
    r.check(
        "login: settings, lsblk, tz list, date, security, whoami, help and cpus work before the login",
        open.iter().all(|&i| !b1[i].contains(REFUSED))
            && b1[open[0]].contains("Europe/Berlin")
            && b1[open[1]].contains("d0p1")
            && b1[open[2]].contains("Europe/Berlin")
            && b1[open[4]].contains("DerpOS login: on (1 account(s)), nobody is logged in")
            && b1[open[7]].contains("CPU 3"),
    );
    r.check(
        "login: a wrong password and an unknown name give the same answer",
        b1[wrong].contains("wrong user name or password") && b1[stranger].contains("wrong user name or password"),
    );
    r.check(
        "login: after a wrong password the next try waits and is not checked, even with the right password",
        b1[wrong].contains("delayed") && b1[soon].contains("wait") && b1[soon].contains("not logged in"),
    );
    r.check(
        "login: the right password logs in",
        b1[good].contains("logged in as alice") && b1[good].contains("\nalice\n"),
    );
    r.check(
        "login: with the session mount, ls and cat work",
        b1[mount_in].contains("mounted d0p1") && b1[ls_in].contains("DEMO") && b1[cat_in].contains("mount d0p1"),
    );
    r.check("login: a second login is refused until logout", b1[twice].contains("is logged in"));
    r.check("login: user list needs the session", b1[list1].contains("alice"));
    r.check("login: the clipboard is empty for the next session", b1[pasted].contains("clipboard: got ''"));
    r.check("login: logout ends the session's programs", !b1[jobs_out].contains("running"));
    r.check(
        "login: logout ends the session",
        b1[logout].contains("logged out") && b1[who_out].contains("not logged in"),
    );
    r.check(
        "login: after logout everything is refused again, scripts included",
        after.iter().all(|&i| b1[i].contains(REFUSED)),
    );
    r.check(
        "login: more accounts; passwd asks for the old password and changes it",
        b1[bob].contains("user bob added")
            && b1[back].contains("logged in as alice")
            && b1[list2].contains("alice")
            && b1[list2].contains("bob")
            && b1[pw_bad].contains("wrong password")
            && b1[pw_ok].contains("password changed"),
    );
    r.check(
        "login: the old password no longer works, the new one does",
        !b1[old].contains("logged in as alice") && b1[new].contains("logged in as alice"),
    );
    r.check(
        "login: selftest covers the store parser, the command table and the backoff",
        b1[selftest].contains("passed") && !b1[selftest].contains("FAILED"),
    );
    let line_of =
        |out: &str, tty: &str| out.lines().find(|l| l.trim_start().starts_with(tty)).unwrap_or("").to_string();
    r.check(
        "login: a login on console 1 does not log in console 2",
        line_of(&b1[vt_one], "tty1 ").contains("alice") && line_of(&b1[vt_one], "tty2 ").contains("user -"),
    );
    r.check(
        "login: a logout on console 1 leaves console 2 logged in, console 1 is locked again",
        line_of(&b1[vt_after], "tty1 ").contains("user -")
            && line_of(&b1[vt_after], "tty2 ").contains("alice")
            && b1[vt_refused].contains(REFUSED),
    );
    let secrets = [PW, PW2, BOB, "wrongpass"];
    r.check(
        "login: no typed password appears in any output (not echoed, not printed)",
        !b1.all().any(|o| secrets.iter().any(|p| o.contains(p))),
    );
    // the raw disk, read from the host: the store is there, the passwords are nowhere on it
    let disk = fs::read(&kept).unwrap_or_default();
    let found = |text: &str| disk.windows(text.len()).any(|w| w == text.as_bytes());
    r.check(
        "login: derpos.users has names and salted hashes and no password",
        found("user=alice:") && found("user=bob:") && !secrets.iter().any(|p| found(p)),
    );

    // the desktop: a `logout` in a terminal window brings up the login screen, which takes the password
    let screen = r.boot_stick(
        "screen.img",
        "# login test
",
    );
    let (ok, out) = r.gui(
        "screen",
        Some(&screen),
        &[
            "--boot-disk",
            "type:user add alice",
            "expect:New password:",
            "type:hunter22",
            "expect:Again:",
            "type:hunter22",
            "expect:user alice added",
            "type:login alice",
            "expect:Password:",
            "type:hunter22",
            "expect:logged in as alice",
            "type:settings set Storage.Mount d0p1",
            "type:gui trace",
            "wait:3",
            "type:logout",
            "expect:gui: login screen shown",
            "wait:1",
            "type:alice",
            "type:wrongpass",
            "expect:gui: login refused: wrong user name or password",
            "wait:1",
            "shot:login.png",
            "wait:2",
            "type:hunter22",
            "expect:gui: login ok",
            "expect:mounted d0p1 (FAT32)",
        ],
    );
    r.check(
        "login: the desktop shows a login screen after logout; a wrong password is refused, the right one works and mounts",
        ok,
    );
    if !ok {
        r.say(last_chars(&out, 1500).to_string());
    }

    // 3. the next start: the login is on at the first prompt, the accounts come from the boot volume
    let mut s = Steps::default();
    let who = s.c("whoami");
    let mount = s.c("mount d0p1");
    let bob = s.login("bob", BOB);
    // the other account first: removing one's own ends the session
    let del_alice = s.c("user del alice");
    let del_bob = s.c("user del bob");
    let open_again = s.c("whoami");
    let mount_again = s.c("mount d0p1");
    let o = r.boot(disks, s.list);
    r.check(
        "login: at the next start the login is on and the accounts were read from the boot volume",
        o[who].contains("not logged in") && o[mount].contains(REFUSED) && o[bob].contains("logged in as bob"),
    );
    r.check(
        "login: user del removes accounts; without any account the system is open again",
        o[del_bob].contains("user bob removed")
            && o[del_alice].contains("user alice removed")
            && o[open_again].contains("no login")
            && o[mount_again].contains("mounted d0p1"),
    );
}
