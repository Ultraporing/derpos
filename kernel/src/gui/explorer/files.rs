//! The folder listing of the explorer: clicks on the buttons and rows, drag and drop, opening entries.

use super::context::Pending;
use super::{Browser, ROW, actions, browser_list, buttons, main_area, numbered, selected_index};
use crate::files::Files;
use crate::fs::Kind;
use crate::gui::draw::Rect;
use crate::gui::viewer::{VIEW_LIMIT, Viewer};
use alloc::format;
use alloc::string::{String, ToString};

impl Browser {
    pub(super) fn click_main(&mut self, files: &mut Files, area: Rect, x: i32, y: i32) -> Option<Viewer> {
        let [up, unmount] = buttons(area);
        let [new, delete, copy, paste, rename] = actions(area);
        self.renaming = None; // any click ends the typing
        let write_button = new.contains(x, y) || delete.contains(x, y) || paste.contains(x, y) || rename.contains(x, y);
        if self.mounted && !self.writable && write_button {
            self.read_only_notice();
            return None;
        }
        if self.mounted && rename.contains(x, y) {
            let selected = self
                .selected
                .and_then(|n| self.entries.get(n))
                .map(|e| (format!("{}/{}", self.path.trim_end_matches('/'), e.name), e.name.clone()));
            match selected {
                Some(entry) => {
                    super::trace::line(&format!("gui: explorer renaming {}", entry.1));
                    self.renaming = Some(entry);
                }
                None => self.status = String::from("select something first"),
            }
            return None;
        }
        if self.mounted && (new.contains(x, y) || delete.contains(x, y) || copy.contains(x, y) || paste.contains(x, y))
        {
            let was_armed = core::mem::take(&mut self.armed);
            let selected = self
                .selected
                .and_then(|n| self.entries.get(n))
                .map(|e| format!("{}/{}", self.path.trim_end_matches('/'), e.name));
            let outcome: Result<String, &str> = if new.contains(x, y) {
                let mut name = String::from("NewDir");
                let mut n = 1;
                while files.exists(&format!("{}/{name}", self.path.trim_end_matches('/'))) {
                    n += 1;
                    name = format!("NewDir{n}");
                }
                files
                    .make_dir(&format!("{}/{name}", self.path.trim_end_matches('/')))
                    .map(|()| format!("created {name}"))
            } else if delete.contains(x, y) {
                match selected.clone() {
                    None => Err("select something first"),
                    Some(_) if !was_armed => {
                        self.armed = true;
                        Ok(String::from("press Delete again to remove it"))
                    }
                    Some(path) if files.is_guarded(&path, true) => {
                        self.ask_boot(Pending::Remove(path));
                        return None;
                    }
                    Some(path) => files.remove_all(&path).map(|()| String::from("deleted")),
                }
            } else if copy.contains(x, y) {
                match selected.clone() {
                    None => Err("select something first"),
                    Some(path) => files.spot_of(&path).map(|spot| {
                        self.clipboard = Some(spot);
                        format!("copied {path}")
                    }),
                }
            } else {
                match self.clipboard.clone() {
                    None => Err("nothing copied yet"),
                    Some(from) => {
                        let name = if from.name().is_empty() { "copy" } else { from.name() };
                        let dir = self.path.trim_end_matches('/');
                        let mut target = format!("{dir}/{name}");
                        let mut n = 1;
                        while files.exists(&target) {
                            n += 1;
                            target = format!("{dir}/{}", numbered(name, n));
                        }
                        if files.is_guarded(&target, false) {
                            self.ask_boot(Pending::Copy(from, target));
                            return None;
                        }
                        files.copy_spot(&from, &target).map(|()| String::from("pasted"))
                    }
                }
            };
            let armed = self.armed;
            let clipboard = self.clipboard.clone();
            self.refresh(files);
            self.armed = armed;
            self.clipboard = clipboard;
            self.status = match outcome {
                Ok(message) => message,
                Err(e) => format!("error: {e}"),
            };
            if armed {
                self.selected = selected_index(&self.entries, &self.path, selected.as_deref());
            }
            return None;
        }
        if up.contains(x, y) {
            self.up(files);
        } else if unmount.contains(x, y) && self.mounted {
            if self.on_system_volume() {
                self.status = String::from("the system runs from it");
                super::trace::line("gui: explorer unmount refused: system volume");
            } else {
                self.eject(files);
            }
        } else if browser_list(area).contains(x, y) {
            let n = self.scroll + ((y - browser_list(area).y) / ROW) as usize;
            // the first click selects, a click on the selected row opens it when the
            // button goes up; moving the mouse first drags the row to a folder instead
            if n < self.rows() {
                self.grabbed = Some(n);
                self.open_on_release = self.selected == Some(n);
                if !self.open_on_release {
                    self.selected = Some(n);
                    self.armed = false;
                    self.status.clear();
                }
            }
        }
        None
    }

    pub fn release_nowhere(&mut self) {
        self.grabbed = None;
        self.open_on_release = false;
    }

    pub fn holding(&self) -> bool {
        self.grabbed.is_some()
    }

    /// The mouse button went up: a drop on a folder (or on Up, for the parent) moves the grabbed row there.
    pub fn release(&mut self, files: &mut Files, area: Rect, x: i32, y: i32) -> Option<Viewer> {
        let from_row = self.grabbed.take()?;
        let area = main_area(area);
        let open = core::mem::take(&mut self.open_on_release);
        let [up, ..] = buttons(area);
        let list = browser_list(area);
        let dir = self.path.trim_end_matches('/').to_string();
        let row = (list.contains(x, y)).then(|| self.scroll + ((y - list.y) / ROW) as usize);
        let target = if up.contains(x, y) {
            dir.rsplit_once('/')
                .map(|(parent, _)| if parent.is_empty() { String::from("/") } else { parent.to_string() })
                .filter(|_| !dir.is_empty())
        } else {
            row.filter(|&m| m != from_row)
                .and_then(|m| self.entries.get(m))
                .filter(|e| matches!(e.kind, Kind::Directory))
                .map(|e| format!("{dir}/{}", e.name))
        };
        if let Some(target) = target {
            if !self.writable {
                self.read_only_notice();
                return None;
            }
            let name = self.entries.get(from_row)?.name.clone();
            let (from, to) = (format!("{dir}/{name}"), format!("{}/{name}", target.trim_end_matches('/')));
            if files.is_guarded(&from, true) || files.is_guarded(&to, false) {
                self.ask_boot(Pending::Move(from, to));
                return None;
            }
            let result = files.move_any(&from, &to);
            self.refresh(files);
            self.selected = None;
            self.status = match result {
                Ok(()) => format!("moved {name} to {target}"),
                Err(e) => format!("error: {e}"),
            };
            return None;
        }
        if open && row == Some(from_row) {
            return self.activate(files, from_row);
        }
        None
    }

    pub(super) fn activate(&mut self, files: &mut Files, n: usize) -> Option<Viewer> {
        let entry = self.entries.get(n)?;
        let path = format!("{}/{}", self.path.trim_end_matches('/'), entry.name);
        match entry.kind {
            Kind::Directory => {
                self.path = path;
                self.scroll = 0;
                self.refresh(files);
            }
            Kind::Symlink(_) => self.status = String::from("symbolic links are not followed"),
            // programs and DerpScript run, as Run in the right-click menu does
            Kind::File if super::context::script_kind(&entry.name) == Some("") => {
                self.status = format!("running {}", entry.name);
                self.launch = Some(path);
            }
            Kind::File if entry.size > VIEW_LIMIT => self.status = String::from("file too large to view"),
            Kind::File => match files.read(&path) {
                Ok(data) => {
                    self.status.clear();
                    return Some(Viewer::new(entry.name.clone(), path.clone(), &data));
                }
                Err(e) => self.status = format!("error: {e}"),
            },
        }
        None
    }
}
