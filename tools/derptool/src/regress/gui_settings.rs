//! gui-settings: the Settings app. Opening from the start menu, the clock and the keyboard indicator, the pages,
//! immediate apply with a visible save result, reset, layout order, the time zone picker and the first setup.

use super::*;

pub fn g_gui_settings_all(r: &mut R) {
    g_gui_settings(r);
    g_gui_settings_entry(r);
}

fn g_gui_settings(r: &mut R) {
    let (ok, out) = r.gui(
        "gui",
        None,
        &[
            "type:gui trace",
            "wait:3",
            // start menu entry 5: Settings
            "key:meta_l",
            "key:down",
            "key:down",
            "key:down",
            "key:down",
            "key:ret",
            "expect:gui: settings opened: region",
            "expect:gui: settings zones: 80 of 80 have a place on the map",
            "shot:settings-region",
            // region dropdown: Tab to it, Up changes the region at once; the save fails on the read-only ESP and says so
            "key:tab",
            "key:down",
            "expect:gui: settings region:",
            "expect:gui: settings not saved:",
            // sidebar: Keyboard page, pick a layout in the lists
            "move:200,106",
            "click",
            "expect:gui: settings page: keyboard",
            // Date & Time through the sidebar, automatic time toggle (Tab to it, space)
            "move:200,126",
            "click",
            "expect:gui: settings page: datetime",
            "shot:settings-datetime",
            "move:352,194",
            "click",
            "expect:gui: settings automatic time: off",
            "move:352,194",
            "click",
            "expect:gui: settings automatic time: on",
            // the manual change opens the fields
            // off again: the manual change is disabled while automatic time is on
            "move:352,194",
            "click",
            "move:636,256",
            "click",
            "expect:gui: settings manual time opened",
            "move:532,207",
            "click",
            "wait:1",
            // clock display tab: seconds
            "move:540,88",
            "click",
            "wait:1",
            "move:352,252",
            "click",
            "expect:gui: settings clock: weekday=1 date=1 seconds=1",
            // reset to defaults
            "move:832,557",
            "click",
            "expect:gui: settings reset:",
            "key:ctrl-alt-q",
        ],
    );
    r.check(
        "settings: opens from the start menu with the map data and applies a change at once",
        ok && out.contains("gui: settings region:"),
    );
    r.check(
        "settings: a change that cannot be saved says so and keeps applying",
        out.contains("gui: settings not saved:"),
    );
    r.check(
        "settings: pages, toggles, manual time and reset to defaults work",
        out.contains("automatic time: off")
            && out.contains("manual time opened")
            && out.contains("seconds=1")
            && out.contains("gui: settings reset:"),
    );
}

fn g_gui_settings_entry(r: &mut R) {
    // the tray clock opens Date & Time, the keyboard indicator opens Keyboard; the first setup has a Done button
    let (ok, out) = r.gui(
        "gui",
        None,
        &[
            "type:set GUI_SETUP=1",
            "type:gui trace",
            "wait:3",
            "expect:gui: settings opened: region (setup)",
            "key:tab",
            "key:tab",
            "move:1002,785",
            "click",
            "expect:gui: settings page: keyboard",
            "move:1230,785",
            "click",
            "expect:gui: settings page: datetime",
            "move:868,557",
            "click",
            "expect:gui: settings setup done",
            "key:ctrl-alt-q",
        ],
    );
    r.check(
        "settings: the first setup opens by itself, the keyboard indicator and the clock open their pages",
        ok && out.contains("(setup)") && out.contains("page: keyboard") && out.contains("setup done"),
    );
}
