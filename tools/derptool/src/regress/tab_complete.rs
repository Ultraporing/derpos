//! tab-complete: Tab in the shell's line editor (issue #57). On the text console the keys come over the serial line
//! (a Tab is byte 9), in a desktop terminal window as PS/2 keys (`key:tab`). What a completed line does is checked,
//! not only its echo: `cat` of a completed name prints the file, a completed settings key is set.

use super::*;

pub fn g_tab_complete(r: &mut R) {
    let disk = r.new_disk("tab.img");
    let mut p = Plan::default();
    let setup = p.add(steps![
        "mount d0p1 -w",
        "write tcalpha.txt alpha-content",
        "write tcbeta.txt beta-content",
        "mkdir tcdir",
        "write tcdir/inner.txt inner-content",
        "write \"zz space.txt\" spaced-content"
    ]);
    let command = p.add(steps![b"callc\t"]);
    let file = p.add(steps![b"cat tcb\t", b"cat tcd\tin\t", b"cat zz\t", b"cat TCA\t"]);
    let settings = p.add(steps![
        b"settings set DateTime.Timez\tEurope/Berlin",
        "settings get DateTime.Timezone",
        b"tz set Asia/Toky\t",
        "settings get DateTime.Timezone",
        b"tz l\t"
    ]);
    let variable = p.add(steps!["set TCVAR=tcvalue-42", b"echo $TCV\t"]);
    // the test disk has two partitions: one Tab completes to `d0p`, the second lists both, a digit and a Tab finish
    let volume = p.add(vec![
        Step::from("umount"),
        Step::N(b"mount d0\t\t".to_vec()),
        Step::U("d0p2", 15.0),
        Step::U("derp> mount d0p", 15.0), // the line shown again: what follows is typed after it
        Step::from(b"1\t"),
        Step::from("ls"),
    ]);
    // two Tabs list the choices and show the line again; a typed letter and a Tab then finish it
    let listing = p.add(vec![
        Step::N(b"cat tc\t\t".to_vec()),
        Step::U("tcdir/", 15.0),
        Step::U("derp> cat tc", 15.0),
        Step::from(b"a\t"),
    ]);
    let all = r.boot(r.ide(&s_(&disk), false), p.steps);

    let o = all.seg(setup);
    let ready = o[0].contains("mounted d0p1");
    if !ready {
        r.say(format!("tab-complete: setup failed: {:?}", o[0]));
    }
    let o = all.seg(command);
    r.check("Tab completes a command name", o[0].contains("callccp") && o[0].contains("CCP (Core Count"));
    let o = all.seg(file);
    r.check("Tab completes a unique file name", ready && o[0].contains("beta-content"));
    r.check("Tab completes a directory with '/' and then a name inside it", o[1].contains("inner-content"));
    r.check("Tab quotes a name with a space", o[2].contains("\"zz space.txt\"") && o[2].contains("spaced-content"));
    r.check("Tab ignores case on FAT", o[3].contains("alpha-content"));
    let o = all.seg(settings);
    r.check("Tab completes a settings key", o[1].contains("Europe/Berlin"));
    r.check("Tab completes a time zone after tz set", o[3].contains("Asia/Tokyo"));
    r.check("Tab completes a sub-command", o[4].contains("tz list") && o[4].contains("Europe/London"));
    let o = all.seg(variable);
    r.check("Tab completes a shell variable", o[1].contains("tcvalue-42"));
    let o = all.seg(volume);
    let both = o[1].lines().any(|l| l.contains("d0p1") && l.contains("d0p2"));
    r.check(
        "Tab completes a volume after mount",
        both && o[1].contains("mounted d0p1") && o[2].contains("tcalpha.txt"),
    );
    let o = all.seg(listing);
    let listed = o[0].lines().any(|l| l.contains("tcalpha.txt") && l.contains("tcbeta.txt") && l.contains("tcdir/"));
    r.check("a second Tab lists the choices in columns", listed && o[0].contains("alpha-content"));

    // the same editor in a desktop terminal window: keys from the PS/2 keyboard
    let mut steps = vec!["type:gui", "wait:3"];
    steps.extend(["key:c", "key:a", "key:l", "key:l", "key:c", "key:tab", "key:ret"]);
    steps.push("expect:CCP (Core Count");
    steps.extend(["key:s", "key:e", "key:c", "key:u", "key:tab", "key:tab"]);
    steps.push("expect:secureboot  security");
    steps.extend(["key:i", "key:tab", "key:ret"]);
    steps.push("expect:kernel write protect");
    let (ok, out) = r.gui("tab-gui", None, &steps);
    r.check("desktop terminal: Tab completes and a second Tab lists", ok && out.contains("secureboot  security"));
}
