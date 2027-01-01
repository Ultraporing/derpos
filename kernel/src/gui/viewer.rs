//! The text viewer and editor. A file that is not plain UTF-8 text can only be looked at. Save and Save As are
//! always in the bar; on a volume mounted read-only the status line says so and Remount offers write access
//! (after a second press, never silently). Closing with unsaved changes asks first.

use super::draw::{BLACK, Canvas, Rect, WHITE, button_row, button_width};
use super::explorer::{BAR, ROW, list_area, remount_writable, visible_rows};
use super::theme;
use super::trace;
use super::widgets::{BAR_WIDTH, Scrollbar, View};
use crate::files::Files;
use crate::highlight::{Lang::Plain, color_on_light};
use crate::i18n::{T, tr};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

#[path = "viewer_clip.rs"]
mod clip;

pub(super) const VIEW_LIMIT: u64 = 256 * 1024;

/// A text file, shown and edited. A file that is not plain UTF-8 text can only be looked at.
pub struct Viewer {
    pub name: String,
    path: String, // empty for a new text without a name
    folder: String,
    lines: Vec<Vec<char>>,
    /// Highlighting: the state at the start of each line as far as known (cut back from the cursor on a key).
    starts: core::cell::RefCell<Vec<crate::highlight::State>>,
    scroll: usize,
    bar: Scrollbar,
    row: usize,
    column: usize,
    editable: bool,
    pub modified: bool,
    crlf: bool,
    final_newline: bool,
    status: String,
    writable: bool,         // the volume takes writes
    prompt: Option<String>, // Save As: the path typed so far
    closing: bool,          // asking what to do with unsaved changes
    armed: bool,            // Remount was pressed once
    done: bool,             // the editor may be closed now
    touched: bool,          // files changed: the explorer lists them again
}

impl Viewer {
    pub(super) fn new(name: String, path: String, data: &[u8]) -> Viewer {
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
        let folder =
            path.rsplit_once('/').map_or(String::from("/"), |(f, _)| String::from(if f.is_empty() { "/" } else { f }));
        Viewer {
            name,
            path,
            folder,
            lines,
            scroll: 0,
            bar: Scrollbar::new(),
            row: 0,
            column: 0,
            editable,
            modified: false,
            crlf,
            final_newline: final_newline || data.is_empty(),
            status: String::new(),
            writable: true,
            prompt: None,
            closing: false,
            armed: false,
            done: false,
            touched: false,
            starts: Default::default(),
        }
    }

    /// The text editor started from the start menu: an empty text without a name; the first save asks for one.
    pub(super) fn untitled(folder: &str) -> Viewer {
        let mut viewer = Viewer::new(String::from("Untitled"), String::new(), b"");
        viewer.folder = String::from(folder);
        viewer
    }

    /// Only for looking at (Open in the context menu).
    pub(super) fn lock(&mut self) {
        self.editable = false;
    }

    /// The file shown, or the folder a new text goes to.
    pub(super) fn place(&self) -> String {
        if self.path.is_empty() { self.folder.clone() } else { self.path.clone() }
    }

    pub(super) fn set_writable(&mut self, writable: bool) {
        self.writable = writable;
    }

    pub(super) fn done(&self) -> bool {
        self.done
    }

    pub(super) fn take_touched(&mut self) -> bool {
        core::mem::take(&mut self.touched)
    }

    fn say(&mut self, text: String) {
        trace::line(&format!("gui: editor {text}"));
        self.status = text;
    }

    /// The window's close button: true if the editor can go at once, false if it asks about unsaved changes.
    pub(super) fn request_close(&mut self) -> bool {
        if self.modified && self.editable {
            self.closing = true;
            trace::line("gui: editor unsaved changes: Save, Discard, Cancel");
            return false;
        }
        true
    }

    pub fn scroll(&mut self, area: Rect, down: bool) {
        let page = visible_rows(area) - 1;
        if !down {
            self.scroll = self.scroll.saturating_sub(page);
        } else if self.scroll + page < self.lines.len() {
            self.scroll += page;
        }
    }

    /// The scroll bar's view: all lines, the rows that fit, the first line shown.
    pub(super) fn view(&self, area: Rect) -> View {
        View::new(self.lines.len(), (list_area(area).h / ROW).max(1) as usize, self.scroll)
    }

    /// Where the lines of text are: below the bar, left of the scroll bar.
    pub(super) fn text_area(area: Rect) -> Rect {
        let list = list_area(area);
        Rect::new(list.x, list.y, list.w - BAR_WIDTH, list.h)
    }

    fn bar_rect(area: Rect) -> Rect {
        Scrollbar::window_edge(list_area(area))
    }

    /// A press on the scroll bar (arrows, track, thumb): true if the point was on it.
    pub fn press_bar(&mut self, area: Rect, x: i32, y: i32) -> bool {
        match self.bar.press(Self::bar_rect(area), self.view(area), x, y) {
            Some(top) => {
                self.scroll = top;
                true
            }
            None => false,
        }
    }

    pub fn drag_bar(&mut self, area: Rect, y: i32) -> bool {
        let Some(top) = self.bar.drag(Self::bar_rect(area), self.view(area), y) else { return false };
        self.scroll = top;
        true
    }

    pub fn release_bar(&mut self) {
        self.bar.release();
    }

    /// Wheel steps, positive towards the start of the text.
    pub fn wheel(&mut self, steps: i32, area: Rect) {
        self.scroll = self.view(area).wheel(steps);
    }

    /// Save, Save As and, on a read-only volume, Remount: as wide as their texts need.
    pub(super) fn bar_buttons(area: Rect) -> [Rect; 3] {
        let widths = [
            button_width(48, &[tr(T::Save)]),
            button_width(72, &[tr(T::SaveAs)]),
            button_width(80, &[tr(T::Remount), tr(T::Sure)]),
        ];
        button_row(area.x + 4, area.y + 3, widths)
    }

    /// The three buttons of the question about unsaved changes: Save, Discard, Cancel.
    pub(super) fn question(area: Rect) -> [Rect; 3] {
        let start = button_width(144, &[tr(T::Unsaved)]);
        let widths =
            [button_width(48, &[tr(T::Save)]), button_width(72, &[tr(T::Discard)]), button_width(64, &[tr(T::Cancel)])];
        button_row(area.x + start, area.y + 3, widths)
    }

    pub fn click(&mut self, files: &mut Files, area: Rect, x: i32, y: i32) {
        if self.closing {
            let [save, discard, cancel] = Self::question(area);
            if save.contains(x, y) {
                self.save(files);
                self.done = !self.modified;
                self.closing = self.modified;
            } else if discard.contains(x, y) {
                self.done = true;
            } else if cancel.contains(x, y) {
                self.closing = false;
            }
        } else if Self::bar_buttons(area)[0].contains(x, y) {
            self.prompt = None;
            self.save(files);
        } else if Self::bar_buttons(area)[1].contains(x, y) {
            self.ask_name();
        } else if !self.writable && Self::bar_buttons(area)[2].contains(x, y) {
            self.remount(files);
        } else if list_area(area).contains(x, y) {
            let list = list_area(area);
            self.row = (self.scroll + ((y - list.y) / ROW) as usize).min(self.lines.len() - 1);
            self.column = (((x - list.x - 4) / 8).max(0) as usize).min(self.lines[self.row].len());
        }
    }

    fn ask_name(&mut self) {
        if self.editable {
            self.armed = false;
            self.prompt = Some(String::new());
            trace::line("gui: editor save as prompt");
        } else {
            self.say(String::from("not saved: this file is only shown, it is not plain text"));
        }
    }

    /// The second press of Remount: the volume is mounted read-write again (the first one only asks).
    fn remount(&mut self, files: &mut Files) {
        if !core::mem::replace(&mut self.armed, true) {
            self.say(format!("press {} again to allow writes to this volume", tr(T::Remount)));
            return;
        }
        self.armed = false;
        match remount_writable(files, &self.place()) {
            Ok(name) => {
                self.writable = true;
                self.touched = true;
                self.say(format!("{name} is now mounted read-write"));
            }
            Err(e) => self.say(format!("not remounted: {e}")),
        }
    }

    fn text(&self) -> String {
        let newline = if self.crlf { "\r\n" } else { "\n" };
        let mut text = String::new();
        for (n, line) in self.lines.iter().enumerate() {
            text.extend(line.iter());
            if n + 1 < self.lines.len() || self.final_newline {
                text.push_str(newline);
            }
        }
        text
    }

    /// Writes the text to `path`. A volume that is mounted read-only says so and writes nothing.
    fn write_to(&mut self, files: &mut Files, path: &str) -> bool {
        if !self.editable {
            self.say(String::from("not saved: this file is only shown, it is not plain text"));
            return false;
        }
        if !self.writable {
            self.say(format!("not saved: the volume is read-only ({} lets you write)", tr(T::Remount)));
            return false;
        }
        let text = self.text();
        match files.write(path, text.as_bytes()) {
            Ok(()) => {
                self.say(format!("saved {} bytes", text.len()));
                true
            }
            Err(e) => {
                self.say(format!("not saved: {e}"));
                false
            }
        }
    }

    pub fn save(&mut self, files: &mut Files) {
        if self.path.is_empty() {
            return self.ask_name(); // a new text has no name yet
        }
        let path = self.path.clone();
        if self.write_to(files, &path) {
            self.modified = false;
            self.touched = true;
        }
    }

    /// Enter in the Save As prompt: a path (relative ones start in the folder of the file). An existing file
    /// other than this one is never replaced.
    fn save_as(&mut self, files: &mut Files, typed: &str) {
        let typed = typed.trim();
        let target = if typed.starts_with('/') {
            String::from(typed)
        } else {
            format!("{}/{typed}", self.folder.trim_end_matches('/'))
        };
        let name = target.rsplit('/').next().unwrap_or("");
        if name.is_empty() || name == "." || name == ".." {
            self.say(String::from("not saved: that is not a file name"));
        } else if target != self.path && files.exists(&target) {
            self.say(String::from("not saved: that file exists"));
        } else if self.write_to(files, &target) {
            self.name = String::from(name);
            self.starts.borrow_mut().clear(); // another type maybe
            self.folder =
                String::from(target.rsplit_once('/').map_or("/", |(f, _)| if f.is_empty() { "/" } else { f }));
            self.path = target;
            self.modified = false;
            self.touched = true;
        }
    }

    /// A key in the Save As prompt.
    fn prompt_key(&mut self, files: &mut Files, c: char) {
        let Some(name) = &mut self.prompt else { return };
        match c {
            '\x1b' => self.prompt = None,
            '\r' | '\n' => {
                let typed = core::mem::take(name);
                self.prompt = None;
                self.save_as(files, &typed);
            }
            '\x08' | '\x7F' => {
                name.pop();
            }
            c if !c.is_control() && !('\u{E000}'..='\u{F8FF}').contains(&c) && name.len() < 250 => name.push(c),
            _ => {}
        }
    }

    /// A typed key (a character or one of the cursor keys). Ctrl+S is `\x13`.
    pub fn key(&mut self, files: &mut Files, area: Rect, c: char) {
        use crate::text::{DELETE, DOWN, END, HOME, LEFT, RIGHT, UP};
        if self.closing {
            if c == '\x1b' {
                self.closing = false;
            }
            return;
        }
        if self.prompt.is_some() {
            return self.prompt_key(files, c);
        }
        if c == '\x13' {
            return self.save(files);
        }
        if c == '\x03' {
            return self.copy_line();
        }
        if !self.editable {
            if c == ' ' || c == '\x08' {
                self.scroll(area, c == ' ');
            }
            return;
        }
        self.status.clear();
        self.starts.borrow_mut().truncate(self.row);
        let len = |lines: &Vec<Vec<char>>, row: usize| lines[row].len();
        match c {
            '\x18' => self.cut_line(),
            '\x16' => self.paste(),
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

    pub fn draw(&self, canvas: &mut Canvas, area: Rect, focus: bool, pointer: (i32, i32)) {
        canvas.fill(area, WHITE);
        canvas.fill(Rect::new(area.x, area.y, area.w, BAR), theme::palette().panel);
        let mut left;
        if self.closing {
            let [save, discard, cancel] = Self::question(area);
            canvas.label(area.x + 4, area.y + 5, tr(T::Unsaved), (save.x - area.x - 8) / 8, BLACK);
            canvas.button(save, tr(T::Save), 0xF0D890);
            canvas.button(discard, tr(T::Discard), 0xF0B0B0);
            canvas.button(cancel, tr(T::Cancel), theme::palette().button);
            left = cancel.x + cancel.w + 8;
        } else {
            let can = self.editable && self.writable;
            let save = if self.modified && can {
                0xF0D890
            } else if can {
                theme::palette().face
            } else {
                0xD4D4D4
            };
            canvas.button(Self::bar_buttons(area)[0], tr(T::Save), save);
            let save_as = Self::bar_buttons(area)[1];
            canvas.button(save_as, tr(T::SaveAs), if can { theme::palette().face } else { 0xD4D4D4 });
            left = save_as.x + save_as.w + 4;
            if !self.writable {
                let label = tr(if self.armed { T::Sure } else { T::Remount });
                let remount = Self::bar_buttons(area)[2];
                let face = if self.armed { 0xF0B0B0 } else { theme::palette().button };
                canvas.button(remount, label, face);
                left = remount.x + remount.w + 4;
            }
        }
        let position = if let Some(typed) = &self.prompt {
            format!("{} (name or /path): {typed}_", tr(T::SaveAs))
        } else if !self.status.is_empty() {
            self.status.clone()
        } else if self.editable {
            let read_only = if self.writable { "" } else { "read-only volume, " };
            format!(
                "{read_only}line {}, column {}{}",
                self.row + 1,
                self.column + 1,
                if self.modified { " *" } else { "" }
            )
        } else {
            format!("read only, line {} of {}", (self.scroll + 1).min(self.lines.len()), self.lines.len())
        };
        canvas.label(left, area.y + 5, &position, ((area.w - 64 - (left - area.x)) / 8).max(1), BLACK);
        let list = list_area(area);
        let view = self.view(area);
        // the scroll bar, when the text does not fit, takes the right edge
        let room = list.w - 8 - if view.scrollable() { BAR_WIDTH } else { 0 };
        let rows = (list.h / ROW) as usize;
        let lang = if crate::highlight::enabled() { crate::highlight::lang_for(&self.name) } else { Plain };
        let classes =
            crate::highlight::classes_cached(lang, &self.lines, &mut self.starts.borrow_mut(), self.scroll, rows);
        for (row, line) in self.lines.iter().skip(self.scroll).take(rows).enumerate() {
            let y = list.y + row as i32 * ROW;
            let class = |k: usize| classes.get(row).and_then(|c| c.get(k)).map_or(BLACK, |&c| color_on_light(c));
            let colored = line.iter().enumerate().map(|(k, &c)| (if c == '\t' { ' ' } else { c }, class(k)));
            canvas.text_colored(list.x + 4, y + 1, colored, room / 8);
        }
        if self.editable && focus && (self.scroll..self.scroll + (list.h / ROW) as usize).contains(&self.row) {
            let y = list.y + (self.row - self.scroll) as i32 * ROW;
            canvas.fill(Rect::new(list.x + 4 + self.column as i32 * 8, y, 2, ROW), 0x1030C0);
        }
        if view.scrollable() {
            self.bar.draw(canvas, Self::bar_rect(area), view, pointer);
        }
    }
}
