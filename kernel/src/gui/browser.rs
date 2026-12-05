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

pub struct Browser {
    path: String,
    mounted: bool,
    entries: Vec<DirEntry>,
    volumes: Vec<(String, String)>, // name, description
    scroll: usize,
    status: String,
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
        }
    }

    /// Reads the current directory again (the shell may have changed things).
    pub fn refresh(&mut self, files: &mut Files) {
        self.status.clear();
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
        let at = self.path.rfind('/').unwrap_or(0).max(1);
        self.path.truncate(at);
        self.scroll = 0;
        self.refresh(files);
    }

    /// Returns a viewer when the click opened a file.
    pub fn click(&mut self, files: &mut Files, area: Rect, x: i32, y: i32) -> Option<Viewer> {
        let [up, unmount, previous, next] = buttons(area);
        let page = visible_rows(area);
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
        } else if list_area(area).contains(x, y) {
            let n = self.scroll + ((y - list_area(area).y) / ROW) as usize;
            return self.activate(files, n);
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
        canvas.button(up, "Up", 0xF0F0F0);
        canvas.button(unmount, "Unmount", 0xF0F0F0);
        canvas.glyph_button(previous, 0x18);
        canvas.glyph_button(next, 0x19);
        let title = if !self.status.is_empty() {
            &self.status
        } else if self.mounted {
            &self.path
        } else {
            "Volumes (click to mount)"
        };
        canvas.label(area.x + 128, area.y + 5, title, (area.w - 128 - 56) / 8, BLACK);

        let list = list_area(area);
        let columns = (list.w - 8) / 8;
        for (row, n) in (self.scroll..self.rows()).take((list.h / ROW) as usize).enumerate() {
            let y = list.y + row as i32 * ROW;
            canvas.fill(Rect::new(list.x, y, list.w, ROW), if row % 2 == 0 { WHITE } else { 0xEEF2F8 });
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
    lines: Vec<Vec<u8>>, // CP437
    scroll: usize,
}

impl Viewer {
    fn new(name: String, data: &[u8]) -> Viewer {
        let lines = String::from_utf8_lossy(data)
            .lines()
            .map(|line| {
                line.chars()
                    .map(|c| match c {
                        '\t' => b' ',
                        c if c < ' ' => b'.',
                        c => crate::text::to_cp437(c),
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
        canvas.glyph_button(previous, 0x18);
        canvas.glyph_button(next, 0x19);
        let position = format!("line {} of {}", (self.scroll + 1).min(self.lines.len()), self.lines.len());
        canvas.label(area.x + 4, area.y + 5, &position, (area.w - 64) / 8, BLACK);
        let list = list_area(area);
        for (row, line) in self.lines.iter().skip(self.scroll).take((list.h / ROW) as usize).enumerate() {
            let y = list.y + row as i32 * ROW;
            canvas.text(list.x + 4, y + 1, line.iter().copied(), (list.w - 8) / 8, BLACK);
        }
    }
}
