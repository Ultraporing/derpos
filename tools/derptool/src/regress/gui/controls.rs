//! The tab control, list view, editable combo box, scroll bars, focus messages and `WM_GETMINMAXINFO`
//! (`userland/windows/controls`, #240), for a 64 and a 32 bit program: the same clicks, the same answers.

use super::super::*;

/// The window's client area starts at 308,181 (the program places it); the steps below are screen places.
const STEPS: &[&str] = &[
    "expect:minmax",
    "expect:tabs 2 0 Advanced 41 14 34 306 116",
    "expect:list 12 row C 102 3 1 -1",
    "expect:combo 2 banana",
    "expect:scroll 40 0 99 20 0",
    "expect:client 467 281",
    "expect:active 1",
    "expect:window focus",
    "wait:2",
    "shot:win-controls",
    // the second tab
    "move:428,202",
    "click",
    "expect:window unfocus",
    "expect:notify 1 -7",
    "expect:notify 1 -2",
    "expect:notify 1 -552 0",
    "expect:notify 1 -551 1",
    // the first row of the list, then twice the third
    "move:358,339",
    "click",
    "expect:notify 1 -8",
    "expect:notify 2 -7",
    "expect:notify 2 -101 0 3 0 100",
    "expect:notify 2 -2 0 0 100",
    "move:358,371",
    // both clicks in one go, well within the double click time
    "mon:mouse_button 1\nmouse_button 0\nmouse_button 1\nmouse_button 0",
    "expect:notify 2 -101 0 0 3 100",
    "expect:notify 2 -101 2 3 0 102",
    "expect:notify 2 -2 2 0 102",
    "expect:notify 2 -3 2 0 102",
    "key:down",
    "expect:notify 2 -101 3 3 0 103",
    "move:528,321",
    "click",
    "expect:notify 2 -108 -1 1",
    // the field of the editable combo box takes text
    "move:648,201",
    "click",
    "expect:command 3 3",
    "key:x",
    "expect:command 3 5",
    // the background keeps the focus where it is
    "move:558,443",
    "click",
    "key:w",
    "move:558,443",
    "rclick",
    "expect:command 3 4",
    "key:i",
    "expect:field bananaxw -1",
    "move:758,201",
    "click",
    "expect:command 3 7",
    "move:658,255",
    "click",
    "expect:command 3 1",
    "expect:command 3 8",
    "move:558,443",
    "rclick",
    "key:i",
    "expect:field cherry 2",
    // EN_SETFOCUS and EN_KILLFOCUS, by SetFocus and by a click
    "key:f",
    "expect:command 4 256",
    "move:558,443",
    "rclick",
    "expect:command 4 512",
    // the scroll bar control: arrow, page, thumb
    "move:760,369",
    "click",
    "expect:hscroll 1 1 1",
    "expect:hscroll 1 8 1",
    "move:728,369",
    "click",
    "expect:hscroll 1 3 1",
    "wait:1",
    "move:683,369",
    "down",
    "move:750,369",
    "up",
    "expect:hscroll 1 4 1 1",
    // an arrow let go outside the window ends when the pointer comes back without the button
    "move:636,369",
    "down",
    "move:900,600",
    "up",
    "move:700,300",
    "new:hscroll 1 8 1",
    // the window's own bar
    "move:783,381",
    "click",
    "expect:vscroll 0 3 1",
    "expect:vscroll 0 8 1",
    // BN_SETFOCUS of a button with BS_NOTIFY
    "move:668,403",
    "click",
    "expect:command 6 6",
    "expect:command 6 0",
    "move:558,443",
    "rclick",
    "key:p",
    "expect:page 1 0 1 0",
    // a press on the window released over its scroll bar still ends there
    "move:558,443",
    "down",
    "move:783,381",
    "up",
    "new:release",
    "wait:1",
    "shot:win-controls-used",
    // the sizing stops at what WM_GETMINMAXINFO allowed: narrower, then wider
    "move:793,320",
    "down",
    "move:500,320",
    "up",
    "expect:size 387 281",
    "wait:1",
    "move:713,320",
    "down",
    "move:1000,320",
    "up",
    "expect:size 527 281",
    "key:h",
    "expect:hostile -1 0 -1 0 -1 0 0 0 0",
    "expect:bounded 1",
    "expect:again 0",
    "expect:cut 259",
    "expect:emptied 0",
    "key:q",
    "expect:end",
];

pub(super) fn check(r: &mut R, udisk: &std::path::Path) {
    for (bits, run, name) in [
        (64, "type:run zctl64.exe", "desktop: the controls, scroll bars and focus messages of a Windows program"),
        (32, "type:run zctl32.exe", "desktop: the same controls for a 32 bit Windows program"),
    ] {
        let mut steps = vec!["cmd:mount d0p1", "type:gui trace", "wait:2", run];
        steps.extend_from_slice(STEPS);
        let (ok, _) = r.gui(&format!("gui-controls{bits}"), Some(udisk), &steps);
        r.check(name, ok);
    }
}
