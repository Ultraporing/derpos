//! gui-taskmgr: the Task Manager. A program sleeps in the background; Ctrl+Shift+Esc opens the window (at 180,60,
//! 780x520), the program is in the table and ends with Del and a confirmation, the kernel's row refuses. The
//! Performance tab draws its graphs (their grid and CPU line colors are counted), and after the window is closed
//! `ps` shows the program as done. The desktop reports with `gui: taskmgr ...` lines under `gui trace`.

use super::*;

/// The last `gui: taskmgr rows:` line.
fn last_rows(out: &str) -> String {
    out.lines()
        .filter_map(|l| l.find("gui: taskmgr rows: ").map(|at| l[at + 19..].to_string()))
        .last()
        .unwrap_or_default()
}

pub fn g_gui_taskmgr(r: &mut R) {
    let udisk = r.udisk.clone();
    let (ok, out) = r.gui(
        "gui",
        Some(&udisk),
        &[
            "cmd:mount d0p1",
            "type:gui trace",
            "wait:3",
            "type:run musl.elf sleep 60 &",
            "wait:2",
            "key:ctrl-shift-esc",
            "expect:gui: taskmgr opened",
            "expect:gui: taskmgr rows: 1 musl.elf; 0 DerpOS kernel",
            "wait:2",
            // the kernel's row is the last one: it cannot be ended
            "key:end",
            "expect:gui: taskmgr selected 0 DerpOS kernel",
            "key:delete",
            "expect:gui: taskmgr refused: The kernel's own threads cannot be ended.",
            "key:ret",
            // a click on the CPU header sorts by it (largest first), a second one turns the order round
            "move:655,135",
            "click",
            "expect:gui: taskmgr sorted by cpu descending",
            "click",
            "expect:gui: taskmgr sorted by cpu ascending",
            "key:home",
            "expect:gui: taskmgr selected 1 musl.elf",
            "wait:1",
            "shot:taskmgr-processes",
            "key:delete",
            "expect:gui: taskmgr confirm end 1 musl.elf",
            "key:ret",
            "expect:gui: taskmgr ended 1 musl.elf",
            "expect:[1] musl.elf finished",
            "wait:2",
            "key:tab",
            "expect:gui: taskmgr tab performance",
            "wait:8",
            "shot:taskmgr-performance",
            "screen:taskmgr-grid:1280x800:1F4A2E:3000",
            "screen:taskmgr-line:1280x800:3DDC6F:150",
            // the close button of the window
            "move:947,73",
            "click",
            "expect:gui: taskmgr closed",
            "type:ps",
            "expect:done",
            "wait:1",
        ],
    );
    let rows = last_rows(&out);
    let gone = !rows.is_empty() && !rows.contains("musl.elf");
    let ps_done = out.lines().any(|l| l.contains("done (") && l.contains("musl.elf"));
    let ps_running = out.lines().any(|l| l.contains("running") && l.contains("musl.elf") && !l.contains("gui:"));
    r.check(
        "desktop: Ctrl+Shift+Esc opens the task manager, a background program is listed and ended, the kernel refuses",
        ok && gone && ps_done && !ps_running,
    );
    let grid = out.contains("screen taskmgr-grid:") && out.contains("screen taskmgr-line:");
    r.check("desktop: the task manager's Performance tab draws its graphs", ok && grid);
}
