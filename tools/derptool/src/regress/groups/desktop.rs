//! Groups of the desktop: windows, terminals, the explorer, the editor and settings.

use super::*;

pub const GUI_DOS: Group = Group {
    name: "gui-dos",
    needs: 0,
    heavy: false,
    weight: 30,
    checks: &["desktop: a DOS graphics program gets a window, keys and the mouse"],
    run: g_gui_dos,
};

pub const GUI_BGTERM: Group = Group {
    name: "gui-bgterm",
    needs: PROGS,
    heavy: false,
    weight: 45,
    checks: &["background program from the desktop terminal"],
    run: g_gui_bgterm,
};

pub const GUI_KEYS: Group = Group {
    name: "gui-keys",
    needs: PROGS,
    heavy: false,
    weight: 30,
    checks: &[
        "desktop: Esc goes to the program, Ctrl+Alt+Q leaves, Ctrl+C stops it",
        "Ctrl+Alt+Del ends a program that has turned Ctrl+C off",
    ],
    run: g_gui_keys,
};

pub const GUI_SECOND: Group = Group {
    name: "gui-second",
    needs: 0,
    heavy: false,
    weight: 60,
    checks: &["desktop: a second terminal window"],
    run: g_gui_second,
};

pub const GUI_LAUNCH: Group = Group {
    name: "gui-launch",
    needs: PROGS,
    heavy: false,
    weight: 20,
    checks: &["desktop: opening a program in the file browser runs it"],
    run: g_gui_launch,
};

pub const GUI_WIN: Group = Group {
    name: "gui-win",
    needs: PROGS,
    heavy: false,
    weight: 60,
    checks: &[
        "desktop: a Windows program opens a window, gets clicks and keys",
        "desktop: the controls, scroll bars and focus messages of a Windows program",
        "desktop: the same controls for a 32 bit Windows program",
        "desktop: a 32 bit Windows program opens a window, paints, runs its message loop and gets input",
        "desktop: a 32 bit Windows program's menu, accelerator, dialog from resources and message box",
        "desktop: exceptions leave a 32 bit window procedure, more often than its calls may nest",
        "desktop: MessageBox of a Windows program waits for a button",
        "desktop: a 16 bit Windows program opens a window and runs its message loop",
        "desktop: a 16 bit Windows program's menu, button, modal dialog and controls",
        "desktop: a 16 bit Windows program's modeless dialog, accelerators and MoveWindow",
        "desktop: menus, controls, dialogs and minimising of a Windows program",
        "desktop: keyboard navigation in menus and dialogs of a Windows program",
        "desktop: combo box, progress bar, status bar and MENUEX of a Windows program",
    ],
    run: g_gui_win,
};

pub const GUI_FRAMES: Group = Group {
    name: "gui-frames",
    needs: PROGS,
    heavy: false,
    weight: 20,
    checks: &["desktop: minimise, restore from the taskbar and maximise"],
    run: g_gui_frames,
};

pub const GUI_BGOUT: Group = Group {
    name: "gui-bgout",
    needs: PROGS,
    heavy: false,
    weight: 35,
    checks: &["desktop: background output with a second terminal open"],
    run: g_gui_bgout,
};

pub const GUI_TASKMGR: Group = Group {
    name: "gui-taskmgr",
    needs: PROGS,
    heavy: false,
    weight: 45,
    checks: &[
        "desktop: Ctrl+Shift+Esc opens the task manager, a background program is listed and ended, the kernel refuses",
        "desktop: the task manager's Performance tab draws its graphs",
    ],
    run: g_gui_taskmgr,
};

pub const GUI_BLOCK: Group = Group {
    name: "gui-block",
    needs: PROGS,
    heavy: false,
    weight: 40,
    checks: &["desktop: a program in one terminal does not block another"],
    run: g_gui_block,
};

pub const GUI_RESIZE: Group = Group {
    name: "gui-resize",
    needs: 0,
    heavy: false,
    weight: 90,
    checks: &[
        "desktop: terminal window can be resized",
        "desktop: windows resize at all edges and corners, with double-arrow pointers (#97)",
        "desktop: the settings window maximises, restores, resizes and minimises (#97)",
    ],
    run: g_gui_resize,
};

pub const GUI_DND: Group = Group {
    name: "gui-dnd",
    needs: 0,
    heavy: false,
    weight: 45,
    checks: &["desktop file browser: drag and drop moves a file"],
    run: g_gui_dnd,
};

pub const GUI_EDITOR: Group = Group {
    name: "gui-editor",
    needs: 0,
    heavy: false,
    weight: 50,
    checks: &["desktop editor edits and saves a file"],
    run: g_gui_editor,
};

pub const GUI_RENAME: Group = Group {
    name: "gui-rename",
    needs: 0,
    heavy: false,
    weight: 50,
    checks: &["desktop file browser renames a file"],
    run: g_gui_rename,
};

pub const GUI_SETTINGS: Group = Group {
    name: "gui-settings",
    needs: 0,
    heavy: false,
    weight: 60,
    checks: &[
        "settings: opens from the start menu with the map data and applies a change at once",
        "settings: a change that cannot be saved says so and keeps applying",
        "settings: pages, toggles, manual time and reset to defaults work",
        "settings: the first setup opens by itself, the keyboard indicator and the clock open their pages",
    ],
    run: g_gui_settings_all,
};

pub const GUI_START: Group = Group {
    name: "gui-start",
    needs: 0,
    heavy: false,
    weight: 60,
    checks: &[
        "desktop: start menu, power menu and Shell entry",
        "desktop: the taskbar clock shows digits that change every second",
    ],
    run: g_gui_start,
};

pub const GUI_EXPLORER: Group = Group {
    name: "gui-explorer",
    needs: PROGS,
    heavy: false,
    weight: 50,
    checks: &["desktop explorer: mount from the places, files shown, read-only refuses writes, eject"],
    run: g_gui_explorer,
};

pub const GUI_LOCKED: Group = Group {
    name: "gui-locked",
    needs: PROGS,
    heavy: false,
    weight: 30,
    checks: &["desktop explorer: encrypted and unsupported volumes are refused with a message"],
    run: g_gui_locked,
};

pub const GUI_CONTEXT: Group = Group {
    name: "gui-context",
    needs: 0,
    heavy: false,
    weight: 60,
    checks: &[
        "desktop explorer: right-click menu on a file and on empty space, New folder, Properties",
        "desktop explorer: Delete in the context menu asks first and Cancel keeps the file",
    ],
    run: g_gui_context,
};

pub const GUI_RUN_SCRIPT: Group = Group {
    name: "gui-run-script",
    needs: 0,
    heavy: false,
    weight: 40,
    checks: &[
        "desktop explorer: Run in the right-click menu runs a .ds script in a terminal",
        "desktop explorer: a double click runs a .ds script too",
    ],
    run: g_gui_run_script,
};

pub const GUI_UNLOCK: Group = Group {
    name: "gui-unlock",
    needs: 0,
    heavy: false,
    weight: 60,
    checks: &[
        "desktop explorer: Unlock... asks for the passphrase, refuses a wrong one, mounts the volume",
        "desktop explorer: the passphrase is not in the serial log, Lock forgets the key",
    ],
    run: g_gui_unlock,
};

pub const GUI_CONTEXT_RO: Group = Group {
    name: "gui-context-ro",
    needs: 0,
    heavy: false,
    weight: 50,
    checks: &["desktop explorer: read-only volume greys the changing entries and offers a confirmed remount"],
    run: g_gui_context_ro,
};

pub const GUI_VOLUMES: Group = Group {
    name: "gui-volumes",
    needs: 0,
    heavy: false,
    weight: 50,
    checks: &[
        "desktop explorer: Set alias... and Properties in the places menu, saved at once",
        "desktop explorer: the volume the system started from has no Eject",
    ],
    run: g_gui_volumes,
};

pub const GUI_SCROLLBAR: Group = Group {
    name: "gui-scrollbar",
    needs: 0,
    heavy: false,
    weight: 30,
    checks: &[
        "desktop: the mouse wheel scrolls the window under the pointer",
        "desktop: scroll bar thumb drag, track click and arrows",
    ],
    run: g_gui_scrollbar,
};

pub const GUI_THEME: Group = Group {
    name: "gui-theme",
    needs: 0,
    heavy: false,
    weight: 30,
    checks: &[
        "desktop theme: the rat theme is drawn at once and classic comes back (#29)",
        "desktop theme: an unknown theme is refused and the value stays classic",
    ],
    run: g_gui_theme,
};

pub const GUI_MARKS: Group = Group {
    name: "gui-marks",
    needs: 0,
    heavy: false,
    weight: 40,
    checks: &[
        "desktop explorer: every mounted volume is marked and keeps its write access (#69)",
        "desktop explorer: the rat theme colours the widgets, the German buttons and menu fit (#69)",
    ],
    run: g_gui_marks,
};

pub const GUI_EDITOR_NEW: Group = Group {
    name: "gui-editor-new",
    needs: 0,
    heavy: false,
    weight: 60,
    checks: &["desktop editor: New file from the context menu, Save, Save As and the unsaved changes question"],
    run: g_gui_editor_new,
};

pub const GUI_EDITOR_APP: Group = Group {
    name: "gui-editor-app",
    needs: 0,
    heavy: false,
    weight: 70,
    checks: &[
        "desktop: Text editor from the start menu starts empty and saves under a new name",
        "desktop editor: a read-only volume refuses Save with a message and Remount lets it through",
    ],
    run: g_gui_editor_app,
};

pub const GUI_TERMINALS: Group = Group {
    name: "gui-terminals",
    needs: PROGS | COPY,
    heavy: false,
    weight: 200,
    checks: &[
        "desktop terminals: built-ins run side by side, each terminal has its own variables",
        "desktop terminals: Ctrl+C stops the program of its own terminal only",
        "desktop terminals: a volume mounted read-write in one terminal is refused in another",
        "desktop terminals: closing a terminal lets its volume go",
        "desktop terminals: closing a terminal frees its screen (14 opened and ended one after the other)",
        "desktop terminals: a volume mounted read-write before gui is read-write in two terminals",
        "desktop terminals: the explorer and the console see what the terminals wrote to the shared volume",
    ],
    run: g_gui_terminals,
};

pub const GUI_WAYLAND: Group = Group {
    name: "gui-wayland",
    needs: PROGS | COPY,
    heavy: false,
    weight: 110,
    checks: &[
        "desktop: a Wayland client's window gets keys, pointer, clipboard and a new size",
        "desktop: a hostile Wayland client is refused and the desktop goes on",
        "desktop: unmodified Weston (popup, drag and drop), LVGL and wl-clipboard programs, 32 and 64 bit",
        "desktop: OpenGL ES and Vulkan programs with windows, and subsurfaces (Weston, SDL)",
    ],
    run: g_gui_wayland,
};
