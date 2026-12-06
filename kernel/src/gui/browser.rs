//! The file browser and the text viewer. With nothing mounted the browser lists
//! the volumes; a click mounts one read-only.

use super::draw::{BLACK, Canvas, Rect, WHITE};
use crate::files::Files;
use crate::fs::{DirEntry, Kind};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

const ROW: i32 = 18;
const BAR: i32 = 26;
const BROWSER_BAR: i32 = 50; // the file browser has a second row of buttons
const VIEW_LIMIT: u64 = 256 * 1024;

/// Buttons in the bar above the list: Up, Unmount, scroll up, scroll down.
fn buttons(area: Rect) -> [Rect; 4] {
    let y = area.y + 3;
    [
        Rect::new(area.x + 4, y, 40, 20),
        Rect::new(area.x + 48, y, 72, 20),
        Rect::new(area.x + area.w - 52, y, 22, 20),
        Rect::new(area.x + area.w - 26, y, 22, 20),
    ]
}

fn list_area(area: Rect) -> Rect {
    Rect::new(area.x, area.y + BAR, area.w, area.h - BAR)
}

fn visible_rows(area: Rect) -> usize {
    (list_area(area).h / ROW).max(2) as usize
}

/// The browser's list lies lower: New, Delete, Copy and Paste are in a row of their own.
fn browser_list(area: Rect) -> Rect {
    Rect::new(area.x, area.y + BROWSER_BAR, area.w, area.h - BROWSER_BAR)
}

fn browser_rows(area: Rect) -> usize {
    (browser_list(area).h / ROW).max(2) as usize
}

/// New, Delete, Copy, Paste.
fn actions(area: Rect) -> [Rect; 4] {
    let y = area.y + 27;
    [
        Rect::new(area.x + 4, y, 56, 20),
        Rect::new(area.x + 64, y, 64, 20),
        Rect::new(area.x + 132, y, 48, 20),
        Rect::new(area.x + 184, y, 56, 20),
    ]
}

pub struct Browser {
    path: String,
    mounted: bool,
    entries: Vec<DirEntry>,
    volumes: Vec<(String, String)>, // name, description
    scroll: usize,
    status: String,
    selected: Option<usize>,
    armed: bool,                 // Delete was pressed once
    clipboard: Option<String>,   // the path that Copy took
}

impl Browser {
    pub fn new() -> Browser {
        Browser {
            path: String::from("/"),
            mounted: false,
            entries: Vec::new(),
            volumes: Vec::new(),
            scroll: 0,
            status: String::new(),
            selected: None,
            armed: false,
            clipboard: None,
        }
    }

    /// Reads the current directory again (the shell may have changed things).
    pub fn refresh(&mut self, files: &mut Files) {
        self.status.clear();
        self.selected = None;
        self.armed = false;
        self.mounted = files.mounted_name().is_some();
        self.entries.clear();
        if !self.mounted {
            self.path = String::from("/");
            self.volumes = files.volume_list();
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
                }
                Err(e) => self.status = format!("error: {e}"),
            }
        }
        self.scroll = self.scroll.min(self.rows().saturating_sub(1));
    }

    fn rows(&self) -> usize {
        if self.mounted { self.entries.len() } else { self.volumes.len() }
    }

    pub fn up(&mut self, files: &mut Files) {
        self.selected = None;
        let at = self.path.rfind('/').unwrap_or(0).max(1);
        self.path.truncate(at);
        self.scroll = 0;
        self.refresh(files);
    }

    /// Returns a viewer when the click opened a file.
    pub fn click(&mut self, files: &mut Files, area: Rect, x: i32, y: i32) -> Option<Viewer> {
        let [up, unmount, previous, next] = buttons(area);
        let page = browser_rows(area);
        let [new, delete, copy, paste] = actions(area);
        if self.mounted && (new.contains(x, y) || delete.contains(x, y) || copy.contains(x, y) || paste.contains(x, y)) {
            let was_armed = core::mem::take(&mut self.armed);
            let selected = self.selected.and_then(|n| self.entries.get(n)).map(|e| format!("{}/{}", self.path.trim_end_matches('/'), e.name));
            let outcome: Result<String, &str> = if new.contains(x, y) {
                let mut name = String::from("NewDir");
                let mut n = 1;
                while files.exists(&format!("{}/{name}", self.path.trim_end_matches('/'))) {
                    n += 1;
                    name = format!("NewDir{n}");
                }
                files.make_dir(&format!("{}/{name}", self.path.trim_end_matches('/'))).map(|()| format!("created {name}"))
            } else if delete.contains(x, y) {
                match selected.clone() {
                    None => Err("select something first"),
                    Some(_) if !was_armed => {
                        self.armed = true;
                        Ok(String::from("press Delete again to remove it"))
                    }
                    Some(path) => files.remove_all(&path).map(|()| String::from("deleted")),
                }
            } else if copy.contains(x, y) {
                match selected.clone() {
                    None => Err("select something first"),
                    Some(path) => {
                        let message = format!("copied {path}");
                        self.clipboard = Some(path);
                        Ok(message)
                    }
                }
            } else {
                match self.clipboard.clone() {
                    None => Err("nothing copied yet"),
                    Some(from) => {
                        let name = from.rsplit('/').next().unwrap_or("copy");
                        let dir = self.path.trim_end_matches('/');
                        let mut target = format!("{dir}/{name}");
                        let mut n = 1;
                        while files.exists(&target) {
                            n += 1;
                            target = format!("{dir}/{}", numbered(name, n));
                        }
                        files.copy_any(&from, &target).map(|()| String::from("pasted"))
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
            files.execute("umount", "");
            self.scroll = 0;
            self.refresh(files);
        } else if previous.contains(x, y) {
            self.scroll = self.scroll.saturating_sub(page - 1);
        } else if next.contains(x, y) {
            if self.scroll + page < self.rows() {
                self.scroll += page - 1;
            }
        } else if browser_list(area).contains(x, y) {
            let n = self.scroll + ((y - browser_list(area).y) / ROW) as usize;
            if !self.mounted || self.selected == Some(n) {
                return self.activate(files, n);
            }
            // the first click selects, a click on the selected row opens it
            if n < self.rows() {
                self.selected = Some(n);
                self.armed = false;
                self.status.clear();
            }
        }
        None
    }

    fn activate(&mut self, files: &mut Files, n: usize) -> Option<Viewer> {
        if !self.mounted {
            let name = self.volumes.get(n)?.0.clone();
            files.execute("mount", &name); // reports to the terminal
            self.scroll = 0;
            self.refresh(files);
            if !self.mounted {
                self.status = format!("cannot mount {name} (see terminal)");
            }
            return None;
        }
        let entry = self.entries.get(n)?;
        let path = format!("{}/{}", self.path.trim_end_matches('/'), entry.name);
        match entry.kind {
            Kind::Directory => {
                self.path = path;
                self.scroll = 0;
                self.refresh(files);
            }
            Kind::Symlink(_) => self.status = String::from("symbolic links are not followed"),
            Kind::File if entry.size > VIEW_LIMIT => self.status = String::from("file too large to view"),
            Kind::File => match files.read(&path) {
                Ok(data) => {
                    self.status.clear();
                    return Some(Viewer::new(entry.name.clone(), &data));
                }
                Err(e) => self.status = format!("error: {e}"),
            },
        }
        None
    }

    pub fn draw(&self, canvas: &mut Canvas, area: Rect) {
        canvas.fill(area, WHITE);
        canvas.fill(Rect::new(area.x, area.y, area.w, BAR), 0xD8D8D8);
        let [up, unmount, previous, next] = buttons(area);
        canvas.fill(Rect::new(area.x, area.y + BAR, area.w, BROWSER_BAR - BAR), 0xD8D8D8);
        canvas.button(up, "Up", 0xF0F0F0);
        canvas.button(unmount, "Unmount", 0xF0F0F0);
        canvas.glyph_button(previous, '↑');
        canvas.glyph_button(next, '↓');
        if self.mounted {
            let [new, delete, copy, paste] = actions(area);
            canvas.button(new, "New", 0xF0F0F0);
            canvas.button(delete, if self.armed { "Sure?" } else { "Delete" }, if self.armed { 0xF0B0B0 } else { 0xF0F0F0 });
            canvas.button(copy, "Copy", 0xF0F0F0);
            canvas.button(paste, "Paste", 0xF0F0F0);
        }
        let title = if !self.status.is_empty() {
            &self.status
        } else if self.mounted {
            &self.path
        } else {
            "Volumes (click to mount)"
        };
        canvas.label(area.x + 128, area.y + 5, title, (area.w - 128 - 56) / 8, BLACK);

        let list = browser_list(area);
        let columns = (list.w - 8) / 8;
        for (row, n) in (self.scroll..self.rows()).take((list.h / ROW) as usize).enumerate() {
            let y = list.y + row as i32 * ROW;
            let background = if self.selected == Some(n) { 0xB8D0F0 } else if row % 2 == 0 { WHITE } else { 0xEEF2F8 };
            canvas.fill(Rect::new(list.x, y, list.w, ROW), background);
            if !self.mounted {
                canvas.label(list.x + 4, y + 1, &self.volumes[n].1, columns, BLACK);
                continue;
            }
            let e = &self.entries[n];
            let (tag, size, color) = match e.kind {
                Kind::Directory => ("[DIR]", String::new(), 0x1040A0),
                Kind::Symlink(_) => ("[LNK]", String::new(), 0x806000),
                Kind::File => ("", format!("{}", e.size), BLACK),
            };
            canvas.label(list.x + 4, y + 1, tag, 5, color);
            canvas.label(list.x + 52, y + 1, &e.name, columns - 6 - 12, color);
            canvas.label(list.x + list.w - 4 - size.len() as i32 * 8, y + 1, &size, 20, 0x606060);
        }
        if self.rows() == 0 {
            let text = if self.mounted { "(empty)" } else { "no volumes found" };
            canvas.label(list.x + 4, list.y + 1, text, columns, 0x606060);
        }
    }
}

pub struct Viewer {
    pub name: String,
    lines: Vec<Vec<char>>,
    scroll: usize,
}

impl Viewer {
    fn new(name: String, data: &[u8]) -> Viewer {
        let lines = String::from_utf8_lossy(data)
            .lines()
            .map(|line| {
                line.chars()
                    .map(|c| match c {
                        '\t' => ' ',
                        c if c.is_control() => '.',
                        c => c,
                    })
                    .collect()
            })
            .collect();
        Viewer { name, lines, scroll: 0 }
    }

    pub fn scroll(&mut self, area: Rect, down: bool) {
        let page = visible_rows(area) - 1;
        if !down {
            self.scroll = self.scroll.saturating_sub(page);
        } else if self.scroll + page < self.lines.len() {
            self.scroll += page;
        }
    }

    pub fn click(&mut self, area: Rect, x: i32, y: i32) {
        let [_, _, previous, next] = buttons(area);
        if previous.contains(x, y) || next.contains(x, y) {
            self.scroll(area, next.contains(x, y));
        }
    }

    pub fn draw(&self, canvas: &mut Canvas, area: Rect) {
        canvas.fill(area, WHITE);
        canvas.fill(Rect::new(area.x, area.y, area.w, BAR), 0xD8D8D8);
        let [_, _, previous, next] = buttons(area);
        canvas.glyph_button(previous, '↑');
        canvas.glyph_button(next, '↓');
        let position = format!("line {} of {}", (self.scroll + 1).min(self.lines.len()), self.lines.len());
        canvas.label(area.x + 4, area.y + 5, &position, (area.w - 64) / 8, BLACK);
        let list = list_area(area);
        for (row, line) in self.lines.iter().skip(self.scroll).take((list.h / ROW) as usize).enumerate() {
            let y = list.y + row as i32 * ROW;
            canvas.text(list.x + 4, y + 1, line.iter().copied(), (list.w - 8) / 8, BLACK);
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
