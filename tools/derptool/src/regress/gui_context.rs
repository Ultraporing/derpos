//! gui: the explorer's context menu and the editor's Save, Save As, remount and close question.
//! Pixels: the first row of the file list is at y=174 (18 high), the menu opens at the pointer with entries 20
//! high starting 2 below its top; the editor window opens at 220,180 (its bar at y=207).

use super::*;

pub fn g_gui_context(r: &mut R) {
    let (ok, out) = r.gui(
        "gui",
        None,
        &[
            "cmd:mount d0p1 -w",
            "cmd:write note.txt hello",
            "type:gui trace",
            "wait:2",
            "move:850,210",
            "rclick",
            "expect:gui: context menu file note.txt: Open, Edit, Rename, Delete, Properties",
            "move:860,302", // Properties
            "click",
            "expect:gui: message Properties: note.txt",
            "key:ret",
            "move:850,210",
            "rclick",
            "move:860,282", // Delete asks again
            "click",
            "expect:gui: context menu confirm: delete",
            "move:880,302", // Cancel
            "click",
            "move:850,430",
            "rclick",
            "expect:gui: context menu empty: New file, New folder",
            "move:860,462", // New folder
            "click",
            "expect:gui: context new folder NewDir: created NewDir",
            "key:ctrl-alt-q",
            "wait:1",
            "cmd:ls",
            "expect:NewDir",
            "expect:note.txt",
        ],
    );
    r.check("desktop explorer: right-click menu on a file and on empty space, New folder, Properties", ok);
    r.check(
        "desktop explorer: Delete in the context menu asks first and Cancel keeps the file",
        ok && out.contains("context menu confirm: delete") && !out.contains("context deleted"),
    );
}

pub fn g_gui_run_script(r: &mut R) {
    // a DerpScript runs in a terminal from Run in the right-click menu and from a double click (#23); its output
    // is a line of its own, the command line that wrote the script has more on it
    let (ok, out) = r.gui(
        "gui",
        None,
        &[
            "cmd:mount d0p1 -w",
            "cmd:write note.ds echo ran-from-explorer",
            "type:gui trace",
            "wait:2",
            "move:850,210",
            "rclick",
            "expect:gui: context menu file note.ds: Run, Edit, Rename, Delete, Properties",
            "move:860,222", // Run
            "click",
            "expect:gui: launch /note.ds",
            "wait:2",
            "move:850,210",
            "click",
            "wait:1",
            "click",
            "wait:3",
        ],
    );
    let runs = out.lines().filter(|l| l.trim() == "ran-from-explorer").count();
    let launches = out.matches("gui: launch /note.ds").count();
    r.check("desktop explorer: Run in the right-click menu runs a .ds script in a terminal", ok && runs >= 1);
    r.check("desktop explorer: a double click runs a .ds script too", ok && launches >= 2 && runs >= 2);
}

pub fn g_gui_context_ro(r: &mut R) {
    // a volume mounted read-only: the changing entries are greyed, Remount asks, then it works
    let (ok, _) = r.gui(
        "gui",
        None,
        &[
            "cmd:mount d0p1",
            "type:gui trace",
            "wait:2",
            "move:850,430",
            "rclick",
            "expect:gui: context menu empty: New file (read-only), New folder (read-only), Remount read-write...",
            "move:860,462", // greyed: nothing happens
            "click",
            "move:850,430",
            "rclick",
            "move:860,482", // Remount read-write...
            "click",
            "expect:gui: context menu confirm: remount",
            "move:860,442", // Yes
            "click",
            "expect:gui: explorer remounted d0p1 rw",
            "move:850,430",
            "rclick",
            "expect:gui: context menu empty: New file, New folder",
            "move:860,462",
            "click",
            "expect:gui: context new folder NewDir: created NewDir",
            "key:ctrl-alt-q",
            "wait:1",
            "cmd:ls",
            "expect:NewDir",
        ],
    );
    r.check("desktop explorer: read-only volume greys the changing entries and offers a confirmed remount", ok);
}

pub fn g_gui_editor_new(r: &mut R) {
    // New file from the menu opens the editor, Save writes it, Save As makes a copy; a close asks about changes
    let (ok, _) = r.gui(
        "gui",
        None,
        &[
            "cmd:mount d0p1 -w",
            "type:gui trace",
            "wait:2",
            "move:850,430",
            "rclick",
            "move:860,442", // New file
            "click",
            "expect:gui: context new file New.txt",
            "move:500,350", // the text cursor over the editor's text
            "new:gui: pointer text",
            "key:h",
            "key:i",
            "key:ctrl-s",
            "expect:gui: editor saved 3 bytes",
            "move:310,217", // Save As
            "click",
            "expect:gui: editor save as prompt",
            "key:b",
            "key:b",
            "key:ret",
            "expect:gui: editor saved 3 bytes",
            "key:x",
            "move:767,193", // close button: unsaved changes
            "click",
            "expect:gui: editor unsaved changes: Save, Discard, Cancel",
            "move:450,217", // Discard
            "click",
            "expect:gui: editor closed",
            "key:ctrl-alt-q",
            "wait:1",
            "cmd:cat New.txt",
            "expect:hi",
            "cmd:cat bb",
            "expect:hi",
        ],
    );
    r.check("desktop editor: New file from the context menu, Save, Save As and the unsaved changes question", ok);
}

pub fn g_gui_editor_app(r: &mut R) {
    // the start menu's Text editor: an empty text, the first save asks for a name; read-only volumes say so
    let (ok, _) = r.gui(
        "gui",
        None,
        &[
            "cmd:mount d0p1 -w",
            "type:gui trace",
            "wait:2",
            "move:40,785",
            "click",
            "move:60,705", // Text editor
            "click",
            "expect:gui: editor new text",
            "key:x",
            "key:ctrl-s",
            "expect:gui: editor save as prompt",
            "key:e",
            "key:d",
            "key:1",
            "key:ret",
            "expect:gui: editor saved 2 bytes",
            "key:ctrl-alt-q",
            "wait:1",
            "cmd:cat ed1",
            "expect:x",
        ],
    );
    r.check("desktop: Text editor from the start menu starts empty and saves under a new name", ok);
    let (ok, _) = r.gui(
        "gui",
        None,
        &[
            "cmd:mount d0p1",
            "type:gui trace",
            "wait:2",
            "move:850,192", // HELLO.TXT
            "rclick",
            "move:860,224", // Edit
            "click",
            "key:x",
            "key:ctrl-s",
            "expect:gui: editor not saved: the volume is read-only",
            "move:390,217", // Remount, asks once
            "click",
            "expect:gui: editor press Remount again",
            "click",
            "expect:gui: editor d0p1 is now mounted read-write",
            "key:ctrl-s",
            "expect:gui: editor saved",
            "key:ctrl-alt-q",
            "wait:1",
            "cmd:cat HELLO.TXT",
            "expect:xHello",
        ],
    );
    r.check("desktop editor: a read-only volume refuses Save with a message and Remount lets it through", ok);
}
