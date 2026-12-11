//! The right-click menu of the explorer: on a file (Run or Open first, Edit, Rename, Delete, Properties), on a
//! folder (Open, Rename, Delete, Properties) and on empty space (New file, New folder). Everything that changes
//! the volume needs it mounted read-write: on a read-only volume those entries are greyed with a hint, and
//! "Remount read-write" is offered (after a question, never silently). Delete asks again.

use super::{Browser, numbered, type_name};
use crate::files::Files;
use crate::fs::{DirEntry, Kind};
use crate::gui::draw::{BLACK, Canvas, Rect, WHITE};
use crate::gui::trace;
use crate::gui::viewer::{VIEW_LIMIT, Viewer};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

const ITEM: i32 = 20;
/// Most users offered in a menu.
const MAX_USERS: usize = 8;

#[derive(Clone, Copy, PartialEq)]
enum Act {
    Run,
    Open,
    Edit,
    Rename,
    Delete,
    DeleteYes,
    Properties,
    NewFile,
    NewFolder,
    Remount,
    RemountYes,
    /// the mounted (unlocked) volume
    Lock,
    /// the place the menu belongs to
    LockPlace,
    UnlockPlace,
    MountPlace,
    /// "Run as <user>": the user's number in the list of the system's profiles
    RunAs(u8),
    /// "Use <user>" on a system: the default user of its programs
    UseUser(u8),
    AliasPlace,
    PlaceProperties,
    /// the confirmed change of a boot file (`Browser::pending`)
    BootYes,
    Cancel,
}

/// A change of a boot file of the volume the system started from (`files::guard`), done after a confirmation.
pub(super) enum Pending {
    Remove(String),
    Move(String, String),
    Copy(String, String),
}

struct Item {
    label: String,
    act: Act,
    enabled: bool,
}

pub(super) struct Menu {
    x: i32,
    y: i32,
    w: i32,
    items: Vec<Item>,
    target: Option<String>, // the name of the entry the menu belongs to
}

impl Menu {
    fn item_rect(&self, n: usize) -> Rect {
        Rect::new(self.x + 2, self.y + 2 + n as i32 * ITEM, self.w - 4, ITEM)
    }

    fn frame(&self) -> Rect {
        Rect::new(self.x, self.y, self.w, self.items.len() as i32 * ITEM + 4)
    }
}

/// How an entry is run, if it can be: programs and DerpScript run, the other script types only get a message.
fn runnable(e: &DirEntry) -> bool {
    matches!(e.kind, Kind::File) && script_kind(&e.name).is_some()
}

pub(super) fn script_kind(name: &str) -> Option<&'static str> {
    let name = name.to_ascii_lowercase();
    match name.rsplit_once('.').map_or("", |(_, x)| x) {
        "exe" | "elf" | "ds" => Some(""),
        "sh" => Some("shell script"),
        "bat" => Some("batch file"),
        "ps1" => Some("PowerShell script"),
        _ => None,
    }
}

impl Browser {
    pub fn menu_open(&self) -> bool {
        self.menu.is_some()
    }

    pub fn close_menu(&mut self) {
        self.menu = None;
    }

    fn entry_path(&self, name: &str) -> String {
        format!("{}/{name}", self.path.trim_end_matches('/'))
    }

    /// Right button on the list at (x, y): selects the row under it and opens the menu there. `screen` is the
    /// size of the usable screen, the menu stays inside.
    pub fn open_menu(&mut self, area: Rect, x: i32, y: i32, screen: (i32, i32)) {
        self.menu = None;
        self.renaming = None;
        (self.last, self.screen) = ((x, y), screen);
        if self.unlock.is_some() || self.alias.is_some() {
            return;
        }
        let side = Rect::new(area.x, area.y, super::SIDEBAR, area.h);
        if side.contains(x, y) {
            return self.open_place_menu(side, x, y, screen);
        }
        let main = super::main_area(area);
        let list = super::browser_list(main);
        if !self.mounted || !list.contains(x, y) {
            return;
        }
        let row = self.scroll + ((y - list.y) / super::ROW) as usize;
        self.selected = (row < self.rows()).then_some(row);
        self.armed = false;
        let target = self.selected.and_then(|n| self.entries.get(n)).cloned();
        let (kind, mut items) = match &target {
            Some(e) => (e.name.clone(), self.file_items(e)),
            None => (String::from("empty"), self.empty_items()),
        };
        if !self.writable {
            items.push(Item { label: String::from("Remount read-write..."), act: Act::Remount, enabled: true });
        }
        if let Some(name) = self.mounted_name.clone().filter(|n| self.place_encrypted(n) == Some(true)) {
            items.push(Item { label: format!("Lock {name}"), act: Act::Lock, enabled: true });
        }
        if trace::on() {
            let list: Vec<&str> = items.iter().map(|i| i.label.as_str()).collect();
            let what =
                target.as_ref().map_or("", |e| if matches!(e.kind, Kind::Directory) { "folder" } else { "file" });
            trace::line(&format!("gui: context menu {what} {kind}: {}", list.join(", ")).replace("  ", " "));
        }
        self.open_items(x, y, screen, items, target.map(|e| e.name));
    }

    fn place_encrypted(&self, name: &str) -> Option<bool> {
        self.places.list.iter().find(|p| p.name == name).and_then(|p| p.encrypted)
    }

    /// Right button on a place: LUKS volumes get Unlock... or Lock (and Mount when unlocked and not mounted) first,
    /// every volume Set alias... and Properties.
    fn open_place_menu(&mut self, side: Rect, x: i32, y: i32, screen: (i32, i32)) {
        let hit = self.places.hit(side, self.mounted_name.as_deref(), x, y);
        if let Some(super::places::Hit::Os(i)) = hit {
            return self.open_system_menu(i, x, y, screen);
        }
        let Some(super::places::Hit::Place(n)) = hit else { return };
        let Some(place) = self.places.list.get(n) else { return };
        let name = place.name.clone();
        let item = |label: &str, act| Item { label: String::from(label), act, enabled: true };
        let mut items = match place.encrypted {
            Some(false) => alloc::vec![item("Unlock...", Act::UnlockPlace)],
            Some(true) if self.mounted_name.as_deref() == Some(name.as_str()) => {
                alloc::vec![item("Lock", Act::LockPlace)]
            }
            Some(true) => alloc::vec![item("Mount", Act::MountPlace), item("Lock", Act::LockPlace)],
            None => Vec::new(),
        };
        items.push(item("Set alias...", Act::AliasPlace));
        items.push(item("Properties", Act::PlaceProperties));
        if trace::on() {
            let list: Vec<&str> = items.iter().map(|i| i.label.as_str()).collect();
            trace::line(&format!("gui: place menu {name}: {}", list.join(", ")));
        }
        self.open_items(x, y, screen, items, Some(name));
    }

    /// Right button on a detected system: the user its programs run as by default (the current one is marked).
    fn open_system_menu(&mut self, i: usize, x: i32, y: i32, screen: (i32, i32)) {
        let Some(system) = self.places.systems.get(i) else { return };
        let current = crate::files::installs::user_of(system);
        let mut items: Vec<Item> = system
            .profiles
            .iter()
            .take(MAX_USERS)
            .enumerate()
            .map(|(k, p)| {
                let mark = if current.as_deref() == Some(p.as_str()) { "* " } else { "  " };
                Item { label: format!("{mark}Use {p}"), act: Act::UseUser(k as u8), enabled: true }
            })
            .collect();
        if items.is_empty() {
            items.push(Item { label: String::from("no user folders found"), act: Act::Cancel, enabled: false });
        }
        if trace::on() {
            let list: Vec<&str> = items.iter().map(|i| i.label.as_str()).collect();
            trace::line(&format!("gui: system menu {}: {}", system.name, list.join(", ")).replace("  ", " "));
        }
        let name = system.name.clone();
        self.open_items(x, y, screen, items, Some(name));
    }

    /// The user folders of the system the mounted volume belongs to (for "Run as").
    fn run_as_users(&self) -> Vec<String> {
        let system =
            self.mounted_name.as_deref().and_then(|v| crate::files::installs::system_for(&self.places.systems, v));
        system.map(|s| s.profiles.iter().take(MAX_USERS).cloned().collect()).unwrap_or_default()
    }

    fn open_items(&mut self, x: i32, y: i32, screen: (i32, i32), items: Vec<Item>, target: Option<String>) {
        let w = items.iter().map(|i| i.label.chars().count() as i32 * 8 + 24).max().unwrap_or(0).max(120);
        let h = items.len() as i32 * ITEM + 4;
        self.menu = Some(Menu { x: x.min(screen.0 - w).max(0), y: y.min(screen.1 - h).max(0), w, items, target });
    }

    /// A change needs a writable volume: the label says so when it is not.
    fn change(&self, label: &str, act: Act) -> Item {
        if self.writable {
            Item { label: String::from(label), act, enabled: true }
        } else {
            Item { label: format!("{label} (read-only)"), act, enabled: false }
        }
    }

    fn file_items(&self, e: &DirEntry) -> Vec<Item> {
        let plain = |label: &str, act| Item { label: String::from(label), act, enabled: true };
        let mut items = Vec::new();
        match e.kind {
            Kind::Directory => items.push(plain("Open", Act::Open)),
            Kind::Symlink(_) => {}
            Kind::File if runnable(e) => {
                items.push(plain("Run", Act::Run));
                for (k, user) in self.run_as_users().into_iter().enumerate() {
                    items.push(Item { label: format!("Run as {user}"), act: Act::RunAs(k as u8), enabled: true });
                }
            }
            Kind::File => items.push(plain("Open", Act::Open)),
        }
        if matches!(e.kind, Kind::File) && type_name(e) != "Image" {
            items.push(plain("Edit", Act::Edit));
        }
        items.push(self.change("Rename", Act::Rename));
        items.push(self.change("Delete", Act::Delete));
        items.push(plain("Properties", Act::Properties));
        items
    }

    fn empty_items(&self) -> Vec<Item> {
        alloc::vec![self.change("New file", Act::NewFile), self.change("New folder", Act::NewFolder)]
    }

    /// A left click while the menu is open: runs the entry hit. A click beside the menu closes it; a click on a
    /// greyed entry does nothing. Returns a viewer when the entry opened a file.
    pub fn menu_click(&mut self, files: &mut Files, x: i32, y: i32, screen: (i32, i32)) -> Option<Viewer> {
        let menu = self.menu.as_ref()?;
        let Some(n) = (0..menu.items.len()).find(|&n| menu.item_rect(n).contains(x, y)) else {
            self.menu = None;
            return None;
        };
        if !menu.items[n].enabled {
            return None;
        }
        let (act, target, at) = (menu.items[n].act, menu.target.clone(), (menu.x, menu.y));
        self.menu = None;
        let confirm = |label: String, act| {
            alloc::vec![
                Item { label, act, enabled: true },
                Item { label: String::from("Cancel"), act: Act::Cancel, enabled: true },
            ]
        };
        match act {
            Act::Delete => {
                let name = target.clone().unwrap_or_default();
                let path = self.entry_path(&name);
                if files.is_guarded(&path, true) {
                    self.ask_boot(Pending::Remove(path));
                    return None;
                }
                trace::line("gui: context menu confirm: delete");
                self.open_items(at.0, at.1, screen, confirm(format!("Yes, delete {name}"), Act::DeleteYes), target);
                None
            }
            Act::Remount => {
                trace::line("gui: context menu confirm: remount");
                let name = self.mounted_name.clone().unwrap_or_default();
                let label = format!("Yes, allow writes to {name}");
                self.open_items(at.0, at.1, screen, confirm(label, Act::RemountYes), target);
                None
            }
            act => self.do_act(files, act, target),
        }
    }

    fn do_act(&mut self, files: &mut Files, act: Act, target: Option<String>) -> Option<Viewer> {
        let entry = target.as_ref().and_then(|name| self.entries.iter().find(|e| &e.name == name)).cloned();
        let path = target.as_deref().map(|name| self.entry_path(name));
        match (act, entry, path) {
            (Act::Cancel, ..) => self.pending = None,
            (Act::BootYes, ..) => self.change_boot_file(files),
            (Act::AliasPlace, ..) => self.ask_alias(&target.unwrap_or_default()),
            (Act::PlaceProperties, ..) => self.place_properties(&target.unwrap_or_default()),
            (Act::NewFolder, ..) => self.new_folder(files),
            (Act::NewFile, ..) => return self.new_file(files),
            (Act::RemountYes, ..) => self.remount(files),
            (Act::Lock, ..) => {
                if let Some(name) = self.mounted_name.clone() {
                    self.lock_place(files, &name);
                }
            }
            (Act::LockPlace | Act::UnlockPlace | Act::MountPlace, ..) => {
                let name = target.unwrap_or_default();
                match act {
                    Act::LockPlace => self.lock_place(files, &name),
                    Act::UnlockPlace => self.ask_unlock(&name),
                    _ => self.mount_place(files, &name),
                }
            }
            (Act::Rename, Some(e), Some(path)) if self.writable => self.renaming = Some((path, e.name)),
            (Act::DeleteYes, Some(_), Some(path)) if self.writable => {
                let result = files.remove_all(&path);
                self.refresh(files);
                self.status = match result {
                    Ok(()) => String::from("deleted"),
                    Err(e) => format!("error: {e}"),
                };
                trace::line(&format!("gui: context deleted {path}: {}", self.status));
            }
            (Act::UseUser(k), ..) => {
                let name = target.unwrap_or_default();
                if let Some(system) = self.places.systems.iter().find(|s| s.name == name)
                    && let Some(user) = system.profiles.get(k as usize)
                {
                    crate::files::installs::set_user(system, user);
                    trace::line(&format!("gui: system {name} runs programs as {user}"));
                }
            }
            (Act::Run | Act::RunAs(_), Some(e), Some(path)) => match script_kind(&e.name) {
                Some("") => {
                    self.status = format!("running {}", e.name);
                    if let Act::RunAs(k) = act {
                        self.launch_as = self.run_as_users().get(k as usize).cloned();
                        trace::line(&format!("gui: run as {}", self.launch_as.as_deref().unwrap_or("?")));
                    }
                    self.launch = Some(path);
                }
                Some(kind) => {
                    let text = format!(
                        "{} is a {kind}. DerpOS cannot run that type yet. Use Edit to read or change it.",
                        e.name
                    );
                    self.say("Cannot run", text);
                }
                None => {}
            },
            (Act::Open, Some(e), Some(path)) if matches!(e.kind, Kind::Directory) => {
                self.path = path;
                self.scroll = 0;
                self.refresh(files);
            }
            (Act::Open | Act::Edit, Some(e), Some(path)) => return self.open_file(files, &e, &path, act == Act::Open),
            (Act::Properties, Some(e), Some(path)) => self.properties(files, &e, &path),
            _ => self.status = String::from("that entry is gone"),
        }
        None
    }

    fn open_file(&mut self, files: &mut Files, e: &DirEntry, path: &str, view_only: bool) -> Option<Viewer> {
        if e.size > VIEW_LIMIT {
            self.status = String::from("file too large to view");
            return None;
        }
        match files.read(path) {
            Ok(data) => {
                let mut viewer = Viewer::new(e.name.clone(), String::from(path), &data);
                if view_only {
                    viewer.lock();
                }
                Some(viewer)
            }
            Err(error) => {
                self.status = format!("error: {error}");
                None
            }
        }
    }

    fn properties(&mut self, files: &mut Files, e: &DirEntry, path: &str) {
        let size = match e.kind {
            Kind::Directory => match files.list_dir(path) {
                Ok(list) => format!("{} entries", list.iter().filter(|x| x.name != "." && x.name != "..").count()),
                Err(_) => String::from("unknown"),
            },
            Kind::File => format!("{} bytes", e.size),
            Kind::Symlink(_) => String::from("a link"),
        };
        let id = self.mounted_name.clone().unwrap_or_default();
        let shown = files.display_name(&id);
        let volume = if shown == id { id } else { format!("{shown} {id}") };
        let access = if self.writable { "read-write" } else { "read-only" };
        self.say(
            "Properties",
            format!("{}  Type: {}  Size: {size}  Path: {path}  Volume: {volume} ({access})", e.name, type_name(e)),
        );
    }

    fn unique(&self, files: &mut Files, name: &str, numbered_name: bool) -> String {
        let mut candidate = String::from(name);
        let mut n = 1;
        while files.exists(&self.entry_path(&candidate)) {
            n += 1;
            candidate = if numbered_name { numbered(name, n) } else { format!("{name}{n}") };
        }
        candidate
    }

    fn new_folder(&mut self, files: &mut Files) {
        if !self.writable {
            return self.read_only_notice();
        }
        let name = self.unique(files, "NewDir", false);
        let result = files.make_dir(&self.entry_path(&name));
        self.refresh(files);
        self.status = match &result {
            Ok(()) => format!("created {name}"),
            Err(e) => format!("error: {e}"),
        };
        trace::line(&format!("gui: context new folder {name}: {}", self.status));
    }

    /// Creates an empty file and opens it in the editor.
    fn new_file(&mut self, files: &mut Files) -> Option<Viewer> {
        if !self.writable {
            self.read_only_notice();
            return None;
        }
        let name = self.unique(files, "New.txt", true);
        let path = self.entry_path(&name);
        let result = files.write(&path, b"");
        self.refresh(files);
        match result {
            Ok(()) => {
                self.status = format!("created {name}");
                trace::line(&format!("gui: context new file {name}"));
                Some(Viewer::new(name, path, b""))
            }
            Err(e) => {
                self.status = format!("error: {e}");
                None
            }
        }
    }

    /// The user confirmed: unmount (writes back) and mount the same volume read-write.
    fn remount(&mut self, files: &mut Files) {
        match super::mounts::remount_writable(files) {
            Ok(name) => trace::line(&format!("gui: explorer remounted {name} rw")),
            Err(e) => self.say("Cannot remount", e),
        }
        self.refresh(files);
    }

    /// A change of a boot file of the boot volume: asks first, at the place of the last click (`files::guard`).
    pub(super) fn ask_boot(&mut self, pending: Pending) {
        let path = match &pending {
            Pending::Remove(p) | Pending::Move(p, _) => p.clone(),
            Pending::Copy(_, p) => p.clone(),
        };
        let name = String::from(path.rsplit('/').next().unwrap_or(&path));
        trace::line(&format!("gui: context menu confirm: boot file {path}"));
        self.pending = Some(pending);
        let items = alloc::vec![
            Item { label: format!("Yes, change the boot file {name}"), act: Act::BootYes, enabled: true },
            Item { label: String::from("(the system may not start any more)"), act: Act::Cancel, enabled: false },
            Item { label: String::from("Cancel"), act: Act::Cancel, enabled: true },
        ];
        let (at, screen) = (self.last, self.screen);
        self.open_items(at.0, at.1, screen, items, None);
    }

    /// The user confirmed: the waiting change is done with the guard open.
    fn change_boot_file(&mut self, files: &mut Files) {
        let Some(pending) = self.pending.take() else { return };
        let result = files.forced(|f| match &pending {
            Pending::Remove(path) => f.remove_all(path),
            Pending::Move(from, to) => f.move_any(from, to),
            Pending::Copy(from, to) => f.copy_any(from, to),
        });
        self.refresh(files);
        self.status = match result {
            Ok(()) => String::from("boot file changed"),
            Err(e) => format!("error: {e}"),
        };
        trace::line(&format!("gui: explorer boot file: {}", self.status));
    }

    pub fn draw_menu(&self, canvas: &mut Canvas, pointer: (i32, i32)) {
        let Some(menu) = &self.menu else { return };
        let frame = menu.frame();
        canvas.fill(Rect::new(frame.x + 3, frame.y + 3, frame.w, frame.h), 0x303030);
        canvas.fill(frame, 0xE8E8E8);
        canvas.frame(frame, 0x202020);
        for (n, item) in menu.items.iter().enumerate() {
            let r = menu.item_rect(n);
            let hover = item.enabled && r.contains(pointer.0, pointer.1);
            if hover {
                canvas.fill(r, 0x1C3F94);
            }
            let ink = if hover {
                WHITE
            } else if item.enabled {
                BLACK
            } else {
                0x909090
            };
            canvas.label(r.x + 8, r.y + 2, &item.label, r.w / 8 - 1, ink);
        }
    }
}
