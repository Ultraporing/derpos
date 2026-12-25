//! The file explorer: a places sidebar (volumes, mount and eject) and the folder listing with the buttons.
//! Mounting is read-only unless "Mount read-write" is ticked: foreign disks are hostile input.

mod alias;
mod context;
mod files;
mod mounts;
mod places;
mod scroll;
mod unlock;

pub(super) use mounts::remount_writable;

use super::draw::{BLACK, Canvas, Rect, WHITE, button_row, button_width};
use super::theme;
use super::trace;
use super::viewer::Viewer;
use super::widgets::{BAR_WIDTH, Scrollbar};
use crate::files::Files;
use crate::files::route::Spot;
use crate::fs::{DirEntry, Kind};
use crate::i18n::{T, tr};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use places::{Places, SIDEBAR};

pub(super) const ROW: i32 = 18;
pub(super) const BAR: i32 = 26;
const BROWSER_BAR: i32 = 50; // the file browser has a second row of buttons

/// Buttons in the bar above the list: Up and Unmount (the list scrolls with its scroll bar).
pub(super) fn buttons(area: Rect) -> [Rect; 2] {
    let widths = [button_width(40, &[tr(T::Up)]), button_width(72, &[tr(T::Unmount)])];
    button_row(area.x + 4, area.y + 3, widths)
}

pub(super) fn list_area(area: Rect) -> Rect {
    Rect::new(area.x, area.y + BAR, area.w, area.h - BAR)
}

pub(super) fn visible_rows(area: Rect) -> usize {
    (list_area(area).h / ROW).max(2) as usize
}

/// The browser's list lies lower: New, Delete, Copy and Paste are in a row of their own.
fn browser_list(area: Rect) -> Rect {
    Rect::new(area.x, area.y + BROWSER_BAR, area.w, area.h - BROWSER_BAR)
}

/// The folder listing and its buttons: what is right of the places.
fn main_area(area: Rect) -> Rect {
    Rect::new(area.x + SIDEBAR, area.y, area.w - SIDEBAR, area.h)
}

/// New, Delete, Copy, Paste, Rename: as wide as their texts in the current language need.
fn actions(area: Rect) -> [Rect; 5] {
    let widths = [
        button_width(56, &[tr(T::New)]),
        button_width(64, &[tr(T::Delete), tr(T::Sure)]),
        button_width(48, &[tr(T::Copy)]),
        button_width(56, &[tr(T::Paste)]),
        button_width(64, &[tr(T::Rename)]),
    ];
    button_row(area.x + 4, area.y + 27, widths)
}

pub struct Browser {
    path: String,
    mounted: bool,
    writable: bool,        // the volume of the folder shown takes writes
    volume_writable: bool, // the current volume does (the places)
    mounted_name: Option<String>,
    mounted_all: Vec<(String, bool, bool)>, // every mounted volume: id, writable, current
    entries: Vec<DirEntry>,
    places: Places,
    pub notice: Option<(String, String)>, // a message box the desktop shows: title, text
    scroll: usize,
    bar: Scrollbar,
    pub(crate) status: String,
    selected: Option<usize>,
    armed: bool,                        // Delete was pressed once
    clipboard: Option<Spot>,            // what Copy took, on its volume
    renaming: Option<(String, String)>, // path being renamed, the new name typed so far
    grabbed: Option<usize>,             // the row the mouse button went down on
    pub launch: Option<String>,         // a program the user opened: the desktop runs it in a terminal
    pub launch_as: Option<String>,      // the user it was started as ("Run as"), None: the default user
    open_on_release: bool,              // it was already selected: a click without dragging opens it
    menu: Option<context::Menu>,        // the right-click menu
    unlock: Option<unlock::Dialog>,     // the passphrase box of a LUKS volume
    alias: Option<alias::Dialog>,       // the alias box of a volume
    pending: Option<context::Pending>,  // a change of a boot file, waiting for its confirmation
    last: (i32, i32),                   // where the pointer was at the last click (a confirmation opens there)
    screen: (i32, i32),                 // the usable screen, as the last menu saw it
}

impl Browser {
    /// Was a volume mounted at the last `refresh`?
    /// The folder shown.
    pub fn folder(&self) -> &str {
        &self.path
    }

    pub fn is_mounted(&self) -> bool {
        self.mounted
    }

    pub fn new() -> Browser {
        Browser {
            path: String::from("/"),
            mounted: false,
            writable: false,
            volume_writable: false,
            mounted_name: None,
            mounted_all: Vec::new(),
            entries: Vec::new(),
            places: Places::new(),
            notice: None,
            scroll: 0,
            bar: Scrollbar::new(),
            status: String::new(),
            selected: None,
            armed: false,
            clipboard: None,
            renaming: None,
            grabbed: None,
            launch: None,
            launch_as: None,
            open_on_release: false,
            menu: None,
            unlock: None,
            alias: None,
            pending: None,
            last: (0, 0),
            screen: (1024, 768),
        }
    }

    /// Reads the current directory again (the shell may have changed things).
    pub fn refresh(&mut self, files: &mut Files) {
        self.status.clear();
        self.selected = None;
        self.armed = false;
        self.mounted = files.mounted_name().is_some();
        files.sync_volumes();
        // with a volume mounted the list stays as it is until it is unmounted (a probe would mount it a second time)
        if !self.mounted || !self.places.is_probed() {
            self.places.probe(crate::files::volumes_generation(), || (files.places(), files.systems()));
        }
        let volume = files.mounted_volume().map(|(name, writable)| (String::from(name), writable));
        self.volume_writable = volume.as_ref().is_some_and(|v| v.1);
        self.mounted_name = volume.map(|v| v.0);
        let all = files.mounted_list();
        if trace::on() && all != self.mounted_all {
            let shown: Vec<String> = all
                .iter()
                .map(|(id, rw, current)| {
                    format!("{id}={}{}", if *rw { "rw" } else { "ro" }, if *current { "*" } else { "" })
                })
                .collect();
            trace::line(&format!("gui: places mounted {}", shown.join(", ")));
        }
        self.mounted_all = all;
        self.entries.clear();
        if !self.mounted {
            self.path = String::from("/");
        } else {
            let mut result = files.list_dir(&self.path);
            if result.is_err() && self.path != "/" {
                self.path = String::from("/"); // gone, or another volume
                result = files.list_dir(&self.path);
            }
            match result {
                Ok(mut entries) => {
                    entries.retain(|e| e.name != "." && e.name != "..");
                    entries.sort_by(|a, b| {
                        let file = |e: &DirEntry| !matches!(e.kind, Kind::Directory);
                        (file(a), &a.name).cmp(&(file(b), &b.name))
                    });
                    self.entries = entries;
                    if trace::on() {
                        let names: Vec<&str> = self.entries.iter().map(|e| e.name.as_str()).collect();
                        trace::line(&format!("gui: explorer dir {}: {}", self.path, names.join(",")));
                    }
                }
                Err(e) => self.status = format!("error: {e}"),
            }
        }
        // the folder may be on another volume than the current one (a mount point)
        self.writable = self.mounted && files.volume_at(&self.path).is_some_and(|(_, writable)| writable);
        self.scroll = self.scroll.min(self.rows().saturating_sub(1));
    }

    /// The volume shown is the one the system lives on: the explorer neither ejects nor unmounts it.
    fn on_system_volume(&self) -> bool {
        let Some(name) = &self.mounted_name else { return false };
        self.places.list.iter().any(|p| p.name == *name && p.ident.holds_system())
    }

    fn rows(&self) -> usize {
        if self.mounted { self.entries.len() } else { 0 }
    }

    pub fn up(&mut self, files: &mut Files) {
        self.selected = None;
        let at = self.path.rfind('/').unwrap_or(0).max(1);
        self.path.truncate(at);
        self.scroll = 0;
        self.refresh(files);
    }

    /// Is a name or a passphrase being typed? Then the keys go to `key`.
    pub fn is_typing(&self) -> bool {
        self.renaming.is_some() || self.unlock.is_some() || self.alias.is_some()
    }

    /// A key while a name or a passphrase is typed: Enter renames, an empty name cancels.
    pub fn key(&mut self, files: &mut Files, c: char) {
        if self.unlock.is_some() {
            return self.unlock_key(files, c);
        }
        if self.alias.is_some() {
            return self.alias_key(files, c);
        }
        let Some((from, name)) = &mut self.renaming else { return };
        match c {
            '\r' | '\n' => {
                let (from, name) = (from.clone(), name.trim().to_string());
                self.renaming = None;
                let old = from.rsplit('/').next().unwrap_or("").to_string();
                if name.is_empty() || name == old {
                    return;
                }
                let target = format!("{}/{name}", self.path.trim_end_matches('/'));
                let result = if name.contains('/') || name == "." || name == ".." {
                    Err("a name cannot contain / or be . or ..")
                } else if files.exists(&target) {
                    Err("that name is taken")
                } else if files.is_guarded(&from, true) || files.is_guarded(&target, false) {
                    return self.ask_boot(context::Pending::Move(from, target));
                } else {
                    files.move_any(&from, &target)
                };
                self.refresh(files);
                self.status = match result {
                    Ok(()) => format!("renamed to {name}"),
                    Err(e) => format!("error: {e}"),
                };
                trace::line(&format!("gui: explorer {}", self.status));
            }
            '\x08' | '\x7F' => {
                name.pop();
            }
            c if !c.is_control() && !('\u{E000}'..='\u{F8FF}').contains(&c) && name.len() < 200 => name.push(c),
            _ => {}
        }
    }

    /// Returns a viewer when the click opened a file.
    pub fn click(&mut self, files: &mut Files, area: Rect, x: i32, y: i32) -> Option<Viewer> {
        self.last = (x, y);
        if self.unlock.is_some() {
            self.unlock_click(files, area, x, y);
            return None;
        }
        if self.alias.is_some() {
            self.alias_click(files, area, x, y);
            return None;
        }
        let side = Rect::new(area.x, area.y, SIDEBAR, area.h);
        if side.contains(x, y) {
            self.renaming = None;
            self.click_side(files, side, x, y);
            return None;
        }
        self.click_main(files, main_area(area), x, y)
    }

    pub fn draw(&self, canvas: &mut Canvas, area: Rect, pointer: (i32, i32)) {
        self.draw_window(canvas, area, pointer);
        self.draw_unlock(canvas, area);
        self.draw_alias(canvas, area);
    }

    fn draw_window(&self, canvas: &mut Canvas, area: Rect, pointer: (i32, i32)) {
        let side = Rect::new(area.x, area.y, SIDEBAR, area.h);
        self.places.draw(canvas, side, &self.mounted_all, pointer);
        let area = main_area(area);
        canvas.fill(area, WHITE);
        let theme = theme::palette();
        canvas.fill(Rect::new(area.x, area.y, area.w, BAR), theme.panel);
        let [up, unmount] = buttons(area);
        canvas.fill(Rect::new(area.x, area.y + BAR, area.w, BROWSER_BAR - BAR), theme.panel);
        canvas.button(up, tr(T::Up), theme.button);
        canvas.button(unmount, tr(T::Unmount), if self.on_system_volume() { 0xD4D4D4 } else { theme.button });
        if self.mounted {
            let [new, delete, copy, paste, rename] = actions(area);
            // greyed on a read-only volume
            let ink = |on: u32| if self.writable { on } else { 0xD4D4D4 };
            let renaming = if self.renaming.is_some() { theme.row_chosen } else { theme.button };
            canvas.button(rename, tr(T::Rename), ink(renaming));
            canvas.button(new, tr(T::New), ink(theme.button));
            canvas.button(
                delete,
                tr(if self.armed { T::Sure } else { T::Delete }),
                ink(if self.armed { 0xF0B0B0 } else { theme.button }),
            );
            canvas.button(copy, tr(T::Copy), theme.button);
            canvas.button(paste, tr(T::Paste), ink(theme.button));
        }
        let prompt = self.renaming.as_ref().map(|(_, name)| format!("New name: {name}_"));
        let title = if let Some(prompt) = &prompt {
            prompt
        } else if !self.status.is_empty() {
            &self.status
        } else if self.mounted {
            &self.path
        } else {
            tr(T::PickPlace)
        };
        let left = unmount.x + unmount.w + 8 - area.x;
        canvas.label(area.x + left, area.y + 5, title, (area.w - left - 56) / 8, BLACK);

        let list = browser_list(area);
        let columns = (list.w - 8 - BAR_WIDTH) / 8;
        // right edge of the columns: the scroll bar, when there is one, takes its place
        let right = list.x + list.w - if self.rows() > (list.h / ROW).max(1) as usize { BAR_WIDTH } else { 0 };
        for (row, n) in (self.scroll..self.rows()).take((list.h / ROW) as usize).enumerate() {
            let y = list.y + row as i32 * ROW;
            let background = if self.selected == Some(n) {
                theme.row_chosen
            } else if row % 2 == 0 {
                WHITE
            } else {
                theme.row_alt
            };
            canvas.fill(Rect::new(list.x, y, list.w, ROW), background);
            let e = &self.entries[n];
            let (tag, size, color) = match e.kind {
                Kind::Directory => ("[DIR]", String::new(), 0x1040A0),
                Kind::Symlink(_) => ("[LNK]", String::new(), 0x806000),
                Kind::File => ("", format!("{}", e.size), BLACK),
            };
            canvas.label(list.x + 4, y + 1, tag, 5, color);
            canvas.label(list.x + 52, y + 1, &e.name, columns - 6 - 12 - 12, color);
            canvas.label(right - 4 - 12 * 8 - 12 * 8, y + 1, type_name(e), 11, 0x606060);
            canvas.label(right - 4 - size.len() as i32 * 8, y + 1, &size, 12, 0x606060);
        }
        if self.rows() == 0 {
            let text = if self.mounted { tr(T::Empty) } else { tr(T::NothingMounted) };
            canvas.label(list.x + 4, list.y + 1, text, columns, 0x606060);
        }
    }
}

/// The row of a path in the listing, if it is still there.
fn selected_index(entries: &[DirEntry], dir: &str, path: Option<&str>) -> Option<usize> {
    let path = path?;
    entries.iter().position(|e| format!("{}/{}", dir.trim_end_matches('/'), e.name) == path)
}

/// A name with a number in front of the extension: short enough for 8.3 names (REPORT.TXT -> REPORT~2.TXT).
fn numbered(name: &str, n: u32) -> String {
    let (stem, extension) = match name.rfind('.') {
        Some(dot) if dot > 0 => name.split_at(dot),
        _ => (name, ""),
    };
    let stem: String = if stem.chars().count() > 6 { stem.chars().take(6).collect() } else { String::from(stem) };
    format!("{stem}~{n}{extension}")
}

/// What the file is, from its kind and extension.
fn type_name(e: &DirEntry) -> &'static str {
    match e.kind {
        Kind::Directory => "Folder",
        Kind::Symlink(_) => "Link",
        Kind::File => {
            let name = e.name.to_ascii_lowercase();
            let extension = name.rsplit_once('.').map_or("", |(_, x)| x);
            match extension {
                "exe" => "Windows exe",
                "elf" => "ELF program",
                "txt" | "md" | "log" | "rs" | "c" | "h" | "toml" | "cfg" | "ini" | "json" | "csv" => "Text",
                "png" | "jpg" | "bmp" | "gif" => "Image",
                "wav" | "mp3" | "ogg" => "Audio",
                "zip" | "gz" | "xz" | "tar" | "7z" => "Archive",
                _ => "File",
            }
        }
    }
}
