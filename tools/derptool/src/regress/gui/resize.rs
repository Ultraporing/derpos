//! Issue #97: every edge and corner resizes a window and shows a double arrow under the pointer, and the settings
//! window has all three title buttons. Terminal 1 opens at 8,40 (652x412), Settings at 160,40 (760x540).

use super::super::*;

/// The pointer at a place, the picture it takes there.
const HOVER: [(&str, &str); 8] = [
    ("move:658,250", "size-we"),
    ("move:300,450", "size-ns"),
    ("move:9,41", "size-nwse"),
    ("move:658,41", "size-nesw"),
    ("move:9,250", "size-we"),
    ("move:300,41", "size-ns"),
    ("move:658,450", "size-nwse"),
    ("move:9,450", "size-nesw"),
];

/// A drag from a place to another, the frame it leaves.
const DRAGS: [(&str, &str, &str); 9] = [
    ("move:9,250", "move:59,250", "602x412 at 58,40"),
    ("move:300,41", "move:300,61", "602x392 at 58,60"),
    ("move:658,250", "move:698,250", "642x392 at 58,60"),
    ("move:300,450", "move:300,490", "642x432 at 58,60"),
    ("move:59,61", "move:39,41", "662x452 at 38,40"),
    ("move:698,490", "move:658,450", "622x412 at 38,40"),
    ("move:658,41", "move:678,61", "642x392 at 38,60"),
    ("move:39,450", "move:19,470", "662x412 at 18,60"),
    // no smaller than the smallest a window gets
    ("move:678,250", "move:100,250", "300x412 at 18,60"),
];

pub(super) fn check(r: &mut R) {
    let mut steps: Vec<String> = vec!["type:gui trace".into(), "wait:3".into()];
    for (n, (place, picture)) in HOVER.iter().enumerate() {
        // the text cursor in the middle of the terminal first, so that every double arrow is reported anew
        steps.extend(["move:300,250".into(), (*place).into(), format!("new:gui: pointer {picture}")]);
        if n < 4 {
            steps.push(format!("shot:pointer-{picture}"));
        }
    }
    for (from, to, frame) in DRAGS {
        steps.extend([from, "down", to, "up"].map(String::from));
        steps.push(format!("new:gui: window sized {frame}"));
    }
    steps.extend(["shot:window-resized".into(), "key:ctrl-alt-q".into()]);
    let steps: Vec<&str> = steps.iter().map(String::as_str).collect();
    let (ok, _) = r.gui("gui", None, &steps);
    r.check("desktop: windows resize at all edges and corners, with double-arrow pointers (#97)", ok);

    let (ok, _) = r.gui(
        "gui",
        None,
        &[
            "type:gui trace",
            "wait:3",
            "move:1230,785",
            "click",
            "expect:gui: settings page: datetime",
            "wait:1",
            "shot:settings-window",
            "move:887,53",
            "click",
            "new:gui: window maximised",
            "shot:settings-maximised",
            "move:1247,13",
            "click",
            "new:gui: window restored",
            "move:918,300",
            "down",
            "move:1000,300",
            "up",
            "new:gui: window sized 842x540 at 160,40",
            "move:1000,300",
            "down",
            "move:500,300",
            "up",
            "new:gui: window sized 760x540 at 160,40",
            "move:867,53",
            "click",
            "new:gui: window minimised",
            "move:408,785",
            "click",
            "wait:1",
            "shot:settings-back",
            "key:ctrl-alt-q",
        ],
    );
    r.check("desktop: the settings window maximises, restores, resizes and minimises (#97)", ok);
}
