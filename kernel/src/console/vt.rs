//! Virtual consoles: up to six text screens, each with its own picture, cursor, colors, output capture and
//! scrollback (docs/consoles.md). The `Console` holds the state of the console on the screen in its own fields; the
//! others wait in a `Vt` each and are swapped in only while their output is drawn, into their own picture: video
//! memory always shows the console on the screen.

use super::{BLACK, Console, LIGHT_GREY, MAX_ROWS, NO_TERMINAL, screen};
use crate::text;
use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;
use core::mem::swap;

/// Text consoles there can be (Alt+F1 to Alt+F6).
pub const CONSOLES: usize = 6;
/// Panes of the terminal multiplexer (`mux`, docs/mux.md): screens of their own after the consoles.
pub const PANES: usize = 12;
/// Consoles and panes: every one has its own screen, keys, shell, history and variables.
pub const SLOTS: usize = CONSOLES + PANES;
/// Lines of a console that scrolled off the top and can be scrolled back to (Shift+PgUp).
const KEEP_LINES: usize = 500;

/// What a console has of its own while another one is on the screen.
pub(super) struct Vt {
    /// A pane: the size of its picture in pixels, (0, 0) for a console.
    pub(super) size: (usize, usize),
    /// A pane: where its picture sits in the picture of its console's mux screen (None: not shown there).
    pub(super) place: Option<(usize, usize)>,
    /// A console with a mux attached: the picture of its panes, shown instead of its own.
    pub(super) board: Option<Vec<u32>>,
    pane_view: usize,
    pub(super) shadow: Vec<u32>,
    cx: usize,
    cy: usize,
    row_end: [u16; MAX_ROWS],
    fg: u32,
    bg: u32,
    capture: Option<Vec<char>>,
    redirect: Option<String>,
    redirect_outer: Vec<String>,
    tag: u8,
    last_tag: u8,
    text: Vec<Vec<char>>,
    back: VecDeque<String>,
}

impl Vt {
    /// From now on its output is collected as text (a desktop terminal), never drawn.
    pub(super) fn collect(&mut self) {
        self.capture = Some(Vec::new());
    }

    /// What it printed since the last call.
    pub(super) fn take_capture(&mut self) -> Vec<char> {
        self.capture.as_mut().map(core::mem::take).unwrap_or_default()
    }
}

impl Console {
    pub(super) fn exchange(&mut self, vt: &mut Vt) {
        swap(&mut self.shadow, &mut vt.shadow);
        swap(&mut self.cx, &mut vt.cx);
        swap(&mut self.cy, &mut vt.cy);
        swap(&mut self.row_end, &mut vt.row_end);
        swap(&mut self.fg, &mut vt.fg);
        swap(&mut self.bg, &mut vt.bg);
        swap(&mut self.capture, &mut vt.capture);
        swap(&mut self.redirect, &mut vt.redirect);
        swap(&mut self.redirect_outer, &mut vt.redirect_outer);
        swap(&mut self.tag, &mut vt.tag);
        swap(&mut self.last_tag, &mut vt.last_tag);
        swap(&mut self.text, &mut vt.text);
        swap(&mut self.back, &mut vt.back);
        swap(&mut self.board, &mut vt.board);
        swap(&mut self.pane_view, &mut vt.pane_view);
    }

    /// An empty screen for a console that starts now.
    pub(super) fn fresh(&self) -> Vt {
        Vt {
            size: (0, 0),
            place: None,
            board: None,
            pane_view: 0,
            shadow: Vec::new(),
            cx: 0,
            cy: 0,
            row_end: [0; MAX_ROWS],
            fg: LIGHT_GREY,
            bg: BLACK,
            capture: None,
            redirect: None,
            redirect_outer: Vec::new(),
            tag: NO_TERMINAL,
            last_tag: NO_TERMINAL,
            text: Vec::new(),
            back: VecDeque::new(),
        }
    }

    /// Gives a waiting console a picture of the size of the screen (a new one is empty).
    fn fit(&self, vt: &mut Vt) {
        let size = self.pitch() * self.height;
        if self.shadow.is_empty() || vt.shadow.len() == size {
            return;
        }
        vt.shadow = alloc::vec![self.pixel(vt.bg); size];
        (vt.cx, vt.cy, vt.row_end) = (0, 0, [0; MAX_ROWS]);
        vt.text.clear();
    }

    /// Is the output drawn now for a console that is not on the screen?
    pub(super) fn offscreen(&self) -> bool {
        self.drawing != self.shown
    }

    /// Runs `job` on the state of console `vt`: on its own fields when it is on the screen, else on its waiting
    /// state swapped in, with drawing going to its picture only.
    pub(super) fn on<R>(&mut self, vt: u8, job: impl FnOnce(&mut Console) -> R) -> R {
        let at = vt as usize;
        if (CONSOLES..SLOTS).contains(&at) && !self.offscreen() {
            return self.on_pane(vt, job);
        }
        if vt == self.shown || at >= CONSOLES || self.offscreen() {
            return job(self);
        }
        let mut saved = self.vts[at].take().unwrap_or_else(|| self.fresh());
        self.fit(&mut saved);
        self.exchange(&mut saved);
        self.drawing = vt;
        let result = job(self);
        self.drawing = self.shown;
        self.exchange(&mut saved);
        self.vts[at] = Some(saved);
        result
    }

    /// Puts console `vt` on the screen (it starts empty the first time). The caller checked that no desktop runs.
    pub(super) fn show_vt(&mut self, vt: u8) {
        let at = vt as usize;
        if vt == self.shown || at >= CONSOLES || self.offscreen() {
            return;
        }
        let mut next = self.vts[at].take().unwrap_or_else(|| self.fresh());
        self.fit(&mut next);
        self.exchange(&mut next);
        self.vts[self.shown as usize] = Some(next);
        (self.shown, self.drawing, self.view) = (vt, vt, 0);
        if !self.fb.is_null() && !self.shadow.is_empty() {
            self.show(self.height);
            self.blank(true);
        }
    }

    pub(super) fn started(&self, vt: u8) -> bool {
        vt == self.shown || self.vts.get(vt as usize).is_some_and(Option::is_some)
    }

    /// Another orientation or zoom for every console: the one on the screen and the waiting ones.
    pub(super) fn lay_out_all(&mut self, mode: screen::Mode, old_pitch: usize) {
        let old = (self.width, self.height);
        let attached = self.board.take().is_some(); // the mux draws its screen again for the new size
        self.lay_out(mode, old_pitch);
        let new = (self.width, self.height);
        if attached {
            self.board = Some(alloc::vec![self.pixel(BLACK); self.pitch() * self.height]);
            self.show(self.height);
        }
        for at in 0..CONSOLES {
            let Some(mut vt) = self.vts[at].take() else { continue };
            self.exchange(&mut vt);
            self.drawing = at as u8;
            (self.width, self.height) = old;
            self.lay_out(self.mode, old_pitch);
            (self.width, self.height) = new;
            if self.board.is_some() {
                self.board = Some(alloc::vec![self.pixel(BLACK); self.pitch() * self.height]);
            }
            self.drawing = self.shown;
            self.exchange(&mut vt);
            self.vts[at] = Some(vt);
        }
        super::pane::moved();
    }

    /// The pixels of the waiting consoles are kept in the order of the screen: another screen may want the other.
    pub(super) fn swap_colors_waiting(&mut self) {
        for vt in self.vts.iter_mut().flatten() {
            for p in &mut vt.shadow {
                *p = (*p & 0xFF) << 16 | (*p & 0xFF00) | (*p >> 16 & 0xFF);
            }
        }
    }

    /// Remembers the character drawn at the cursor, for the scrollback.
    pub(super) fn note(&mut self, c: char, cells: usize) {
        if self.shadow.is_empty() {
            return; // early boot: no heap yet
        }
        let (cx, cy) = (self.cx, self.cy);
        if self.text.len() <= cy {
            self.text.resize(cy + 1, Vec::new());
        }
        let row = &mut self.text[cy];
        if row.len() < cx + cells.max(1) {
            row.resize(cx + cells.max(1), ' ');
        }
        row[cx] = c;
        if cells == 2 {
            row[cx + 1] = '\0';
        }
    }

    /// The top `rows` rows of the screen went away: they go into the scrollback.
    pub(super) fn scrolled(&mut self, rows: usize) {
        for _ in 0..rows {
            let row = if self.text.is_empty() { Vec::new() } else { self.text.remove(0) };
            let line: String = row.into_iter().filter(|&c| c != '\0').collect();
            if self.back.len() >= KEEP_LINES {
                self.back.pop_front();
            }
            self.back.push_back(String::from(line.trim_end()));
        }
    }

    /// Shift+PgUp and Shift+PgDn: shows the screen `lines` further back (negative: forward), down to the live screen.
    pub(super) fn scroll_view(&mut self, lines: isize) {
        if self.shadow.is_empty() || self.fb.is_null() || self.capture.is_some() || self.offscreen() {
            return;
        }
        if self.board.is_some() {
            return; // a mux is attached: Shift+PgUp scrolls its pane (pane::scroll)
        }
        let view = (self.view as isize).saturating_add(lines).clamp(0, self.back.len() as isize) as usize;
        if view == self.view {
            return;
        }
        self.view = view;
        self.show_back(view);
    }

    /// Shows the screen `view` lines back in the scrollback (0: the live screen).
    pub(super) fn show_back(&mut self, view: usize) {
        if view == 0 {
            self.show(self.height);
            return;
        }
        let (rows, line) = (self.height / 16, 16 * self.pitch());
        let view = view.min(self.back.len());
        let old_lines = view.min(rows);
        let live_rows = rows - old_lines;
        let mut picture = alloc::vec![self.pixel(BLACK); self.shadow.len()];
        picture[old_lines * line..rows * line].copy_from_slice(&self.shadow[..live_rows * line]);
        let first = self.back.len() - view;
        let (fg, bg, pitch, columns) = (self.pixel(LIGHT_GREY), self.pixel(BLACK), self.pitch(), self.width / 8);
        for row in 0..old_lines {
            let mut col = 0;
            for c in self.back[first + row].chars() {
                let g = text::glyph(c);
                if g.cells == 0 || col + g.cells > columns {
                    continue;
                }
                for y in 0..16 {
                    for x in 0..g.cells * 8 {
                        picture[(row * 16 + y) * pitch + col * 8 + x] = if g.pixel(x, y) { fg } else { bg };
                    }
                }
                col += g.cells;
            }
        }
        let live = core::mem::replace(&mut self.shadow, picture);
        self.show(self.height);
        self.shadow = live;
    }

    /// New output on the screen while it is scrolled back: the live screen comes back first.
    pub(super) fn end_view(&mut self) {
        if self.pane && self.pane_view > 0 {
            self.pane_view = 0;
            self.show(self.height);
        }
        if self.view > 0 && !self.offscreen() {
            self.view = 0;
            self.show(self.height);
        }
    }
}
