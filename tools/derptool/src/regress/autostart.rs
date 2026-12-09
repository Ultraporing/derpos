//! autostart: `boot.ds` and `terminal.ds` of the boot partition run before the first prompt (docs/autostart.md).

use super::*;

fn stick(r: &mut R, conf: &str, boot: &str, terminal: &str) -> Vec<String> {
    r.boot_stick_with("autostart.img", conf, &[("boot.ds", boot), ("terminal.ds", terminal)]);
    let mut disks = r.u();
    disks.extend(sv![
        "-drive",
        "format=raw,file=autostart.img,if=none,id=d1",
        "-device",
        "ide-hd,drive=d1,bus=ide.2,bootindex=0"
    ]);
    disks
}

pub fn g_autostart(r: &mut R) {
    let probe = "echo [$AUTO_B][$AUTO_T]";
    let disks = stick(r, "[Autostart]\\nEnabled = yes\\n", "set AUTO_B=1", "set AUTO_T=2");
    let o = r.boot(disks, steps![probe, "settings get Autostart"]);
    r.check("autostart: boot.ds and terminal.ds ran before the first prompt", o[0].contains("[1][2]"));
    r.check("autostart: the settings group Autostart is listed", o[1].contains("Enabled") && o[1].contains("Limit"));

    let disks = stick(r, "[Autostart]\\nEnabled = yes\\n", "set AUTO_B=1\\nfalse\\nset AUTO_X=1", "set AUTO_T=2");
    let o = r.boot(disks, steps!["echo [$AUTO_B][$AUTO_X][$AUTO_T]"]);
    r.check("autostart: a failing boot.ds does not stop the start, terminal.ds still runs", o[0].contains("[1][][2]"));

    let disks = stick(r, "[Autostart]\\nLimit = 50\\n", "set AUTO_B=1", "set AUTO_T=2\\nrepeat 1000000\\ntrue\\nend");
    let o = r.boot(disks, steps![probe]);
    r.check(
        "autostart: an endless terminal.ds is stopped by the step limit and the prompt comes",
        o[0].contains("[1][2]"),
    );

    let disks = stick(r, "[Autostart]\\nEnabled = no\\n", "set AUTO_B=1", "set AUTO_T=2");
    let o = r.boot(disks, steps![probe]);
    r.check("autostart: Autostart.Enabled = no runs nothing", o[0].contains("[][]"));
}
