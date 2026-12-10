//! duress: the opt-in duress PIN and password (issue #44). Off by default; set with the account password; typed at
//! a credential prompt they wipe DerpOS's own secrets (accounts, settings, unlocked keys) and nothing else.

use super::*;

const PW: &str = "hunter22";
const PIN: &str = "4711";
const DPW: &str = "panic-now";
const PIN2: &str = "2468";
const DPW2: &str = "flee-fast";
const REFUSED: &str = "login required: login <name>";
const ACCOUNT: &str = "Account password: ";
const DPIN: &str = "Duress PIN: ";
const DPASS: &str = "Duress password: ";
const CONF: &str = "# duress test conf";

fn set_duress(s: &mut Steps, account: &str, pin: &str, password: &str) -> usize {
    let at =
        s.typed("duress set", &[(ACCOUNT, account), (DPIN, pin), (AGAIN, pin), (DPASS, password), (AGAIN, password)]);
    s.c("echo -");
    at
}

fn found(disk: &[u8], text: &str) -> bool {
    disk.windows(text.len()).any(|w| w == text.as_bytes())
}

/// A stored duress line: `duress=` with a round count and a salt in hex (the kernel image on the stick has the bare
/// word in its self test, so that alone does not count).
fn duress_line(disk: &[u8]) -> bool {
    disk.windows(7).enumerate().filter(|(_, w)| *w == b"duress=").any(|(at, _)| {
        let rest = &disk[at + 7..];
        let digits = rest.iter().take_while(|b| b.is_ascii_digit()).count();
        digits > 0
            && rest.get(digits) == Some(&b':')
            && rest.len() > digits + 33
            && rest[digits + 1..digits + 33].iter().all(u8::is_ascii_hexdigit)
    })
}

pub fn g_duress(r: &mut R) {
    let stick = r.boot_stick("duress.img", CONF);
    let luks = luks_disk(r, "dluks.img");
    let luks2 = luks_disk(r, "dluks2.img");
    let luks_before = fs::read(&luks).unwrap_or_default();
    let luks2_before = fs::read(&luks2).unwrap_or_default();
    // d0: the demo disk (user files), d1: the boot stick, d2 and d3: LUKS disks
    let mut disks = r.u();
    disks.extend(sv![
        "-drive",
        format!("format=raw,file={},if=none,id=d1", base(&stick)),
        "-device",
        "ide-hd,drive=d1,bus=ide.2,bootindex=0"
    ]);
    disks.extend(r.ide_n(&base(&luks), "d2", 3, false));
    disks.extend(r.ide_n(&base(&luks2), "d3", 4, false));

    // 1. set up, then the duress PIN at the `unlock` prompt of another volume while d2p1 is unlocked, d0p1 is
    // mounted read-write and a program runs
    let mut s = Steps::default();
    let lsblk = s.c("lsblk");
    s.typed("user add alice", &[(NEW, PW), (AGAIN, PW)]);
    s.c("echo -");
    let before_login = s.c("duress");
    s.login("alice", PW);
    let status_off = s.c("duress");
    let wrong_account = s.typed("duress set", &[(ACCOUNT, "nope")]);
    s.c("echo -");
    s.c("sleep 2");
    let same = set_duress(&mut s, PW, PIN, PW);
    let letters = s.typed("duress set", &[(ACCOUNT, PW), (DPIN, "12ab"), (AGAIN, "12ab")]);
    s.c("echo -");
    let set = set_duress(&mut s, PW, PIN, DPW);
    let status_on = s.c("duress");
    // the real password wins: made equal to the duress password, it is taken as the real one
    let real1 = s.typed("passwd", &[(CURRENT, PW), (NEW, DPW), (AGAIN, DPW)]);
    s.c("echo -");
    let real2 = s.typed("passwd", &[(CURRENT, DPW), (NEW, PW), (AGAIN, PW)]);
    let still = s.c("whoami");
    // settings saved more than once: on FAT they are written in place, no old copy stays in freed clusters (#70)
    for value in ["yes", "no"] {
        s.c(&format!("settings set clock.seconds {value}"));
        s.c("settings save");
    }
    s.typed("unlock d2p1", &[("Passphrase: ", super::luks::PASS)]);
    let unlocked = s.c("lsblk");
    s.c("mount d0p1 -w");
    s.c("write keep.txt user data stays");
    s.c("run musl.elf sleep 60 &");
    let wipe = s.typed("unlock d3p1", &[("Passphrase: ", PIN)]);
    let who = s.c("whoami");
    let users = s.c("user list");
    let blk = s.c("lsblk");
    let jobs = s.c("ps");
    let status_after = s.c("duress");
    let luks_mount = s.c("mount d2p1");
    s.c("mount d0p1");
    let kept = s.c("cat keep.txt");
    s.c("umount");
    let o = r.boot(disks.clone(), s.list);
    let stick_after = fs::read(&stick).unwrap_or_default();
    let fat_ok = r.disk_ok(&r.work.join("user.img"));
    // the outputs are kept for a look after a failure
    let _ = fs::write(r.work.join("boot1.out.txt"), o.0.join("\n----\n"));

    // 2. the next start: no account; then the duress password at the login prompt
    let mut s = Steps::default();
    let who_next = s.c("whoami");
    s.typed("user add bob", &[(NEW, PW), (AGAIN, PW)]);
    s.c("echo -");
    s.login("bob", PW);
    let set2 = set_duress(&mut s, PW, PIN2, DPW2);
    s.c("logout");
    let wrong = s.typed("login bob", &[(LOGIN, "nope")]);
    s.c("echo after-wrong");
    let soon = s.typed("login bob", &[(LOGIN, PW)]);
    s.c("whoami");
    s.c("sleep 3");
    let gone = s.typed("login bob", &[(LOGIN, DPW2)]);
    let who_gone = s.c("whoami");
    let open = s.c("mount d0p1");
    let p = r.boot(disks.clone(), s.list);
    let stick_end = fs::read(&stick).unwrap_or_default();
    let _ = fs::write(r.work.join("boot2.out.txt"), p.0.join("\n----\n"));

    // 3. the duress password at the `passwd` prompt
    let mut s = Steps::default();
    s.typed("user add carol", &[(NEW, PW), (AGAIN, PW)]);
    s.c("echo -");
    s.login("carol", PW);
    let set3 = set_duress(&mut s, PW, PIN, DPW);
    let at_passwd = s.typed("passwd", &[(CURRENT, DPW)]);
    let who3 = s.c("whoami");
    let q = r.boot(disks, s.list);
    let stick_last = fs::read(&stick).unwrap_or_default();

    r.check(
        "duress: off by default, and the command needs a login",
        o[lsblk].contains("d2p1") && o[before_login].contains(REFUSED) && o[status_off].contains("duress: off"),
    );
    r.check(
        "duress: enabling needs the account password, then a duress PIN and a duress password",
        o[wrong_account].contains("wrong password")
            && !o[wrong_account].contains("Duress PIN")
            && o[set].contains("duress credentials set")
            && o[status_on].contains("duress: on"),
    );
    r.check(
        "duress: a duress credential equal to the account password is refused, the PIN has digits only",
        o[same].contains("must not be the account password") && o[letters].contains("4 to 16 digits"),
    );
    r.check(
        "duress: the real password wins when it equals a duress credential",
        o[real1].contains("password changed") && o[real2].contains("password changed") && o[still].contains("alice"),
    );
    r.check(
        "duress: the duress PIN at the unlock prompt wipes: accounts, programs and derpos.users gone, LUKS locked",
        o[unlocked].contains("unlocked d2p1")
            && o[unlocked].contains("unlocked LUKS")
            && o[wipe].contains("wrong passphrase")
            && o[who].contains("no login")
            && !o[users].contains("alice")
            && o[blk].contains("LUKS")
            && !o[blk].contains("unlocked")
            && !o[jobs].contains("running")
            && o[status_after].contains("duress: off")
            && !o[luks_mount].contains("mounted d2p1"),
    );
    r.check(
        "duress: the store and the settings are overwritten on the stick, no hash is left",
        !stick_after.is_empty()
            && duress_line(b"duress=10000:0123456789abcdef0123456789abcdef:")
            && !found(&stick_after, "user=alice:")
            && !duress_line(&stick_after)
            && !found(&stick_after, CONF),
    );
    r.check(
        "duress: user files on a mounted volume and the encrypted disks stay untouched, the volume stays consistent",
        o[kept].contains("user data stays")
            && fat_ok
            && !luks_before.is_empty()
            && fs::read(&luks).unwrap_or_default() == luks_before
            && fs::read(&luks2).unwrap_or_default() == luks2_before,
    );
    r.check("duress: after the wipe the next start has no account", p[who_next].contains("no login"));
    r.check(
        "duress: with duress on, a wrong password gets the same answer and the same backoff",
        p[set2].contains("duress credentials set")
            && p[wrong].contains("wrong user name or password")
            && p[wrong].contains("delayed")
            && p[soon].contains("wait")
            && p[soon].contains("not logged in"),
    );
    r.check(
        "duress: the duress password at the login prompt wipes too",
        p[gone].contains("there is no account")
            && p[who_gone].contains("no login")
            && p[open].contains("mounted d0p1")
            && !found(&stick_end, "user=bob:")
            && !duress_line(&stick_end),
    );
    r.check(
        "duress: the duress password at the passwd prompt wipes too",
        q[set3].contains("duress credentials set")
            && q[at_passwd].contains("there is no account")
            && q[who3].contains("no login")
            && !found(&stick_last, "user=carol:")
            && !duress_line(&stick_last),
    );
    let secrets = [PW, PIN, DPW, PIN2, DPW2];
    r.check(
        "duress: no typed credential appears in any output",
        !o.all().chain(p.all()).chain(q.all()).any(|t| secrets.iter().any(|x| t.contains(x))),
    );

    // the desktop's login screen: the duress password ends the desktop
    let screen = r.boot_stick("dscreen.img", CONF);
    let (ok, out) = r.gui(
        "dscreen",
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
            "type:duress set",
            "expect:Account password:",
            "type:hunter22",
            "expect:Duress PIN:",
            "type:4711",
            "wait:1",
            "type:4711",
            "expect:Duress password:",
            "type:panic-now",
            "wait:1",
            "type:panic-now",
            "expect:duress credentials set",
            "type:gui trace",
            "wait:3",
            "type:logout",
            "expect:gui: login screen shown",
            "wait:1",
            "type:alice",
            "type:panic-now",
            "expect:gui: session wiped",
            "wait:2",
            "type:whoami",
            "expect:no login",
        ],
    );
    r.check("duress: the duress password at the desktop's login screen wipes and ends the desktop", ok);
    if !ok {
        r.say(last_chars(&out, 1500).to_string());
    }
}
