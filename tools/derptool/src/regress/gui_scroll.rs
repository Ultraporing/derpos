//! gui-scrollbar: the shared scroll bar and the mouse wheel in the terminal window (a terminal at 10,40 with its bar
//! at x=648..659 from y=64 to 448; `help` printed twice fills the scrollback). The desktop reports every move of
//! the view with `gui: scroll terminal wheel|press|drag <first row> of <furthest first row>` under `gui trace`.

use super::*;

/// The numbers of the lines `gui: scroll terminal <cause> A of B`: (A, B).
fn scrolls(out: &str, cause: &str) -> Vec<(i64, i64)> {
    let prefix = format!("gui: scroll terminal {cause} ");
    out.lines()
        .filter_map(|line| {
            let rest = &line[line.find(&prefix)? + prefix.len()..];
            let (at, limit) = rest.split_once(" of ")?;
            Some((at.trim().parse().ok()?, limit.trim().split_whitespace().next()?.parse().ok()?))
        })
        .collect()
}

pub fn g_gui_scrollbar(r: &mut R) {
    let (ok, out) = r.gui(
        "gui",
        None,
        &[
            "type:gui trace",
            "wait:3",
            "type:help",
            "wait:1",
            "type:help",
            "wait:1",
            // the wheel over the terminal: up goes towards older lines, down comes back
            "move:400,300",
            "wheel:2",
            "wheel:-2",
            // the thumb sits at the bottom: grab it and drag it up the track
            "move:653,410",
            "down",
            "move:653,330",
            "move:653,250",
            "up",
            "wait:1",
            "shot:scrollbar-terminal",
            // a click on the track above the thumb pages up
            "move:653,80",
            "click",
            // a click on the arrow at the lower end scrolls one row down
            "move:653,430",
            "click",
            // a click on the arrow at the upper end one row up
            "move:653,69",
            "click",
            "wait:1",
        ],
    );
    let wheel = scrolls(&out, "wheel");
    let drag = scrolls(&out, "drag");
    let press = scrolls(&out, "press");
    let limit = wheel.first().map_or(0, |w| w.1);
    // wheel: two notches up are 6 rows older, two down bring the view back to the end
    let wheel_ok = wheel.len() == 4
        && limit > 20
        && wheel[0].0 == limit - 3
        && wheel[1].0 == limit - 6
        && wheel[2].0 == limit - 3
        && wheel[3].0 == limit;
    r.check("desktop: the mouse wheel scrolls the window under the pointer", ok && wheel_ok);
    // the thumb: grabbed at the end, dragged up the track to the middle
    let end = drag.last().map_or(limit, |d| d.0);
    let thumb_ok = press.first() == Some(&(limit, limit)) && drag.len() >= 2 && end > 5 && end < limit - 20;
    // the track pages up (more than one row), the lower arrow moves one row down, the upper one row up
    let track = press.get(1).map_or(0, |p| p.0);
    let arrows_ok = press.len() == 4 && track < end - 10 && press[2].0 == track + 1 && press[3].0 == track;
    r.check("desktop: scroll bar thumb drag, track click and arrows", ok && thumb_ok && arrows_ok);
}
