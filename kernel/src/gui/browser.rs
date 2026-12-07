//! The file browser and the text viewer. With nothing mounted the browser lists
//! the volumes; a click mounts one read-only.

use super::draw::{BLACK, Canvas, Rect, WHITE};
use crate::files::Files;
use crate::fs::{DirEntry, Kind};
use alloc::format;
use alloc::string::{String, ToString};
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

/// New, Delete, Copy, Paste, Rename.
fn actions(area: Rect) -> [Rect; 5] {
    let y = area.y + 27;
    [
        Rect::new(area.x + 4, y, 56, 20),
        Rect::new(area.x + 64, y, 64, 20),
        Rect::new(area.x + 132, y, 48, 20),
        Rect::new(area.x + 184, y, 56, 20),
        Rect::new(area.x + 244, y, 64, 20),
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
    armed: bool,                        // Delete was pressed once
    clipboard: Option<String>,          // the path that Copy took
    renaming: Option<(String, String)>, // path being renamed, the new name typed so far
    grabbed: Option<usize>,             // the row the mouse button went down on
    pub launch: Option<String>,         // a program the user opened: the desktop runs it in a terminal
    open_on_release: bool,              // it was already selected: a click without dragging opens it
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
            renaming: None,
            grabbed: None,
            launch: None,
            open_on_release: false,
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

    pub fn is_renaming(&self) -> bool {
        self.renaming.is_some()
    }

    /// A key while a name is typed: Enter renames, an empty name cancels.
    pub fn key(&mut self, files: &mut Files, c: char) {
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
                } else {
                    files.copy_any(&from, &target).and_then(|()| files.remove_all(&from))
                };
                self.refresh(files);
                self.status = match result {
                    Ok(()) => format!("renamed to {name}"),
                    Err(e) => format!("error: {e}"),
                };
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
        let [up, unmount, previous, next] = buttons(area);
        let page = browser_rows(area);
        let [new, delete, copy, paste, rename] = actions(area);
        self.renaming = None; // any click ends the typing
        if self.mounted && rename.contains(x, y) {
            let selected = self
                .selected
                .and_then(|n| self.entries.get(n))
                .map(|e| (format!("{}/{}", self.path.trim_end_matches('/'), e.name), e.name.clone()));
            match selected {
                Some(entry) => self.renaming = Some(entry),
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
            if !self.mounted {
                return self.activate(files, n);
            }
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
            let name = self.entries.get(from_row)?.name.clone();
            let result = files.move_any(&format!("{dir}/{name}"), &format!("{}/{name}", target.trim_end_matches('/')));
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
            Kind::File
                if {
                    let n = entry.name.to_ascii_lowercase();
                    n.ends_with(".exe") || n.ends_with(".elf")
                } =>
            {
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
            let [new, delete, copy, paste, rename] = actions(area);
            canvas.button(rename, "Rename", if self.renaming.is_some() { 0xB8D0F0 } else { 0xF0F0F0 });
            canvas.button(new, "New", 0xF0F0F0);
            canvas.button(
                delete,
                if self.armed { "Sure?" } else { "Delete" },
                if self.armed { 0xF0B0B0 } else { 0xF0F0F0 },
            );
            canvas.button(copy, "Copy", 0xF0F0F0);
            canvas.button(paste, "Paste", 0xF0F0F0);
        }
        let prompt = self.renaming.as_ref().map(|(_, name)| format!("New name: {name}_"));
        let title = if let Some(prompt) = &prompt {
            prompt
        } else if !self.status.is_empty() {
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
            let background = if self.selected == Some(n) {
                0xB8D0F0
            } else if row % 2 == 0 {
                WHITE
            } else {
                0xEEF2F8
            };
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

/// A text file, shown and edited. A file that is not plain UTF-8 text can only be looked at.
pub struct Viewer {
    pub name: String,
    path: String,
    lines: Vec<Vec<char>>,
    scroll: usize,
    row: usize,
    column: usize,
    editable: bool,
    pub modified: bool,
    crlf: bool,
    final_newline: bool,
    status: String,
}

impl Viewer {
    fn new(name: String, path: String, data: &[u8]) -> Viewer {
        let (text, editable) = match core::str::from_utf8(data) {
            Ok(t) if !t.chars().any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t')) => (String::from(t), true),
            _ => (String::from_utf8_lossy(data).into_owned(), false),
        };
        let crlf = text.contains("\r\n");
        let final_newline = text.ends_with('\n');
        let mut lines: Vec<Vec<char>> = text
            .lines()
            .map(|line| line.chars().map(|c| if !editable && c.is_control() { '.' } else { c }).collect())
            .collect();
        if lines.is_empty() {
            lines.push(Vec::new());
        }
        Viewer {
            name,
            path,
            lines,
            scroll: 0,
            row: 0,
            column: 0,
            editable,
            modified: false,
            crlf,
            final_newline: final_newline || data.is_empty(),
            status: String::new(),
        }
    }

    pub fn scroll(&mut self, area: Rect, down: bool) {
        let page = visible_rows(area) - 1;
        if !down {
            self.scroll = self.scroll.saturating_sub(page);
        } else if self.scroll + page < self.lines.len() {
            self.scroll += page;
        }
    }

    fn save_button(area: Rect) -> Rect {
        Rect::new(area.x + 4, area.y + 3, 48, 20)
    }

    pub fn click(&mut self, files: &mut Files, area: Rect, x: i32, y: i32) {
        let [_, _, previous, next] = buttons(area);
        if previous.contains(x, y) || next.contains(x, y) {
            self.scroll(area, next.contains(x, y));
        } else if self.editable && Self::save_button(area).contains(x, y) {
            self.save(files);
        } else if list_area(area).contains(x, y) {
            let list = list_area(area);
            self.row = (self.scroll + ((y - list.y) / ROW) as usize).min(self.lines.len() - 1);
            self.column = (((x - list.x - 4) / 8).max(0) as usize).min(self.lines[self.row].len());
        }
    }

    pub fn save(&mut self, files: &mut Files) {
        if !self.editable {
            return;
        }
        let newline = if self.crlf { "\r\n" } else { "\n" };
        let mut text = String::new();
        for (n, line) in self.lines.iter().enumerate() {
            text.extend(line.iter());
            if n + 1 < self.lines.len() || self.final_newline {
                text.push_str(newline);
            }
        }
        match files.write(&self.path, text.as_bytes()) {
            Ok(()) => {
                self.modified = false;
                self.status = format!("saved {} bytes", text.len());
            }
            Err(e) => self.status = format!("not saved: {e}"),
        }
    }

    /// A typed key (a character or one of the cursor keys). Ctrl+S is `\x13`.
    pub fn key(&mut self, files: &mut Files, area: Rect, c: char) {
        use crate::text::{DELETE, DOWN, END, HOME, LEFT, RIGHT, UP};
        if !self.editable {
            if c == ' ' || c == '\x08' {
                self.scroll(area, c == ' ');
            }
            return;
        }
        self.status.clear();
        let len = |lines: &Vec<Vec<char>>, row: usize| lines[row].len();
        match c {
            '\x13' => self.save(files),
            UP if self.row > 0 => {
                self.row -= 1;
                self.column = self.column.min(len(&self.lines, self.row));
            }
            DOWN if self.row + 1 < self.lines.len() => {
                self.row += 1;
                self.column = self.column.min(len(&self.lines, self.row));
            }
            HOME => self.column = 0,
            END => self.column = len(&self.lines, self.row),
            LEFT if self.column > 0 => self.column -= 1,
            LEFT if self.row > 0 => {
                self.row -= 1;
                self.column = len(&self.lines, self.row);
            }
            RIGHT if self.column < len(&self.lines, self.row) => self.column += 1,
            RIGHT if self.row + 1 < self.lines.len() => {
                self.row += 1;
                self.column = 0;
            }
            '\r' | '\n' => {
                let rest = self.lines[self.row].split_off(self.column);
                self.lines.insert(self.row + 1, rest);
                self.row += 1;
                self.column = 0;
                self.modified = true;
            }
            '\x08' | '\x7F' => {
                if self.column > 0 {
                    self.column -= 1;
                    self.lines[self.row].remove(self.column);
                    self.modified = true;
                } else if self.row > 0 {
                    let line = self.lines.remove(self.row);
                    self.row -= 1;
                    self.column = len(&self.lines, self.row);
                    self.lines[self.row].extend(line);
                    self.modified = true;
                }
            }
            DELETE => {
                if self.column < len(&self.lines, self.row) {
                    self.lines[self.row].remove(self.column);
                    self.modified = true;
                } else if self.row + 1 < self.lines.len() {
                    let next = self.lines.remove(self.row + 1);
                    self.lines[self.row].extend(next);
                    self.modified = true;
                }
            }
            c if !c.is_control() && !('\u{E000}'..='\u{F8FF}').contains(&c) && self.lines[self.row].len() < 4000 => {
                self.lines[self.row].insert(self.column, c);
                self.column += 1;
                self.modified = true;
            }
            _ => {}
        }
        // keep the cursor in view
        let page = visible_rows(area);
        if self.row < self.scroll {
            self.scroll = self.row;
        } else if self.row >= self.scroll + page {
            self.scroll = self.row + 1 - page;
        }
    }

    pub fn draw(&self, canvas: &mut Canvas, area: Rect, focus: bool) {
        canvas.fill(area, WHITE);
        canvas.fill(Rect::new(area.x, area.y, area.w, BAR), 0xD8D8D8);
        let [_, _, previous, next] = buttons(area);
        canvas.glyph_button(previous, '↑');
        canvas.glyph_button(next, '↓');
        let mut left = area.x + 4;
        if self.editable {
            canvas.button(Self::save_button(area), "Save", if self.modified { 0xF0D890 } else { 0xE0E0E0 });
            left += 56;
        }
        let position = if !self.status.is_empty() {
            self.status.clone()
        } else if self.editable {
            format!("line {}, column {}{}", self.row + 1, self.column + 1, if self.modified { " *" } else { "" })
        } else {
            format!("read only, line {} of {}", (self.scroll + 1).min(self.lines.len()), self.lines.len())
        };
        canvas.label(left, area.y + 5, &position, (area.w - 64 - (left - area.x)) / 8, BLACK);
        let list = list_area(area);
        for (row, line) in self.lines.iter().skip(self.scroll).take((list.h / ROW) as usize).enumerate() {
            let y = list.y + row as i32 * ROW;
            canvas.text(
                list.x + 4,
                y + 1,
                line.iter().map(|&c| if c == '\t' { ' ' } else { c }),
                (list.w - 8) / 8,
                BLACK,
            );
        }
        if self.editable && focus && (self.scroll..self.scroll + (list.h / ROW) as usize).contains(&self.row) {
            let y = list.y + (self.row - self.scroll) as i32 * ROW;
            canvas.fill(Rect::new(list.x + 4 + self.column as i32 * 8, y, 2, ROW), 0x1030C0);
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
