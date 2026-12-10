//! Panes of the terminal multiplexer (docs/mux.md). A pane is a screen of its own like a console (its own cursor,
//! colours, scrollback, keys and shell) whose picture has the size of its part of the screen. Its output is drawn
//! into that picture only, so nothing it prints can reach past its edges. While its console shows the mux, what it
//! drew is also put on the screen at its place, clipped to that place, and copied into the console's mux picture
//! (`board`), which the screen shows instead of the console's own picture. Layout, keys and shells: `shell/mux`.

use super::vt::Vt;
use super::{BLACK, CONSOLE, CONSOLES, Console, MAX_ROWS, PANES, SLOTS};
use core::ops::Range;
use core::sync::atomic::{AtomicU8, AtomicU32, Ordering};

/// Where the pane being drawn is on the screen: its corner in the picture of the screen, and that picture's size.
#[derive(Clone, Copy)]
pub(super) struct Window {
    x: usize,
    y: usize,
    limit: (usize, usize),
}

/// The console each pane belongs to.
pub(super) static HOME: [AtomicU8; PANES] = [const { AtomicU8::new(0) }; PANES];
/// The pane whose output also goes to the serial port (the focused pane of a mux on console 1).
static MIRRORED: AtomicU8 = AtomicU8::new(u8::MAX);
/// Counts changes of the screen's size or orientation: the mux lays its panes out again.
static MOVED: AtomicU32 = AtomicU32::new(0);

/// The console a pane belongs to; a console is its own.
pub fn home(vt: u8) -> u8 {
    match (vt as usize).checked_sub(CONSOLES) {
        Some(at) if at < PANES => HOME[at].load(Ordering::Relaxed),
        _ => vt,
    }
}

pub(super) fn moved() {
    MOVED.fetch_add(1, Ordering::Relaxed);
}

/// Changes when the screen got another size or orientation (the mux then lays its panes out again).
pub fn screen_generation() -> u32 {
    MOVED.load(Ordering::Relaxed)
}

/// Copies rows `rows` of a picture `width` pixels wide into `board` with its corner at `at`, clipped to `limit`.
fn blit(board: &mut [u32], pitch: usize, limit: (usize, usize), picture: &[u32], width: usize, at: (usize, usize)) {
    let count = width.min(limit.0.saturating_sub(at.0));
    let rows = picture.len().checked_div(width).unwrap_or(0);
    for y in 0..rows.min(limit.1.saturating_sub(at.1)) {
        let to = (at.1 + y) * pitch + at.0;
        if let (Some(dst), Some(src)) = (board.get_mut(to..to + count), picture.get(y * width..y * width + count)) {
            dst.copy_from_slice(src);
        }
    }
}

impl Console {
    /// Writes a pixel of the picture of the screen into video memory (and notes the rows for `take_dirty`).
    fn poke(&mut self, x: usize, y: usize, value: u32) {
        let (fb, stride) = (self.fb, self.stride);
        let (mut top, mut bottom) = self.dirty;
        self.mode.cover(x, y, self.screen.0, self.screen.1, |px, py| {
            // SAFETY: `cover` gives only points inside the screen, which video memory holds `stride` pixels a row
            unsafe { fb.add(py * stride + px).write_volatile(value) };
            (top, bottom) = (top.min(py), bottom.max(py + 1));
        });
        self.dirty = (top, bottom);
    }

    /// A pixel the pane being drawn wrote into its picture: onto the screen at its place, if it is there now.
    pub(super) fn through(&mut self, x: usize, y: usize, value: u32) {
        if x >= self.width || y >= self.height {
            return; // outside the pane: never drawn anywhere
        }
        self.touched = (self.touched.0.min(y), self.touched.1.max(y + 1));
        let Some(w) = self.window else { return };
        let (sx, sy) = (w.x + x, w.y + y);
        if sx < w.limit.0 && sy < w.limit.1 && !self.fb.is_null() {
            self.poke(sx, sy, value);
        }
    }

    /// The first `rows` pixel rows of the pane's picture onto the screen at its place.
    pub(super) fn show_window(&mut self, rows: usize) {
        let rows = rows.min(self.height);
        self.touched = (0, self.touched.1.max(rows));
        let Some(w) = self.window else { return };
        let (width, count) = (self.width, self.width.min(w.limit.0.saturating_sub(w.x)));
        for y in 0..rows.min(w.limit.1.saturating_sub(w.y)) {
            for x in 0..count {
                let value = self.shadow.get(y * width + x).copied().unwrap_or(0);
                self.poke(w.x + x, w.y + y, value);
            }
        }
    }

    /// Runs `job` on the state of pane `vt`, swapped in with the size of its picture.
    pub(super) fn on_pane<R>(&mut self, vt: u8, job: impl FnOnce(&mut Console) -> R) -> R {
        let at = vt as usize;
        let host = home(vt);
        let mut saved = self.vts[at].take().unwrap_or_else(|| self.fresh());
        if saved.size.0 < 8 || saved.size.1 < 16 {
            saved.size = (self.width.max(8), self.height.max(16));
        }
        // a desktop terminal's output is only collected (`term.rs`): it never needs a picture
        if saved.shadow.len() != saved.size.0 * saved.size.1 && !super::term::is_terminal(vt) {
            saved.shadow = alloc::vec![self.pixel(BLACK); saved.size.0 * saved.size.1];
        }
        let live = host == self.shown && self.capture.is_none() && self.view == 0 && self.board.is_some();
        let limit = (self.width, self.height);
        let window = saved.place.filter(|_| live).map(|(x, y)| Window { x, y, limit });
        let size = saved.size;
        self.exchange(&mut saved);
        (self.width, self.height, self.pane, self.window) = (size.0, size.1, true, window);
        self.touched = (usize::MAX, 0);
        // the desktop's terminals on console 1 go to the serial port as the desktop's own output does
        self.mirror = host == 0 && (MIRRORED.load(Ordering::Relaxed) == vt || super::term::is_terminal(vt));
        self.drawing = vt;
        let result = job(self);
        self.drawing = self.shown;
        let (size, touched) = ((self.width, self.height), self.touched);
        (self.width, self.height, self.pane, self.window, self.mirror) = (limit.0, limit.1, false, None, false);
        self.exchange(&mut saved);
        saved.size = size;
        if let Some(place) = saved.place
            && touched.0 < touched.1
        {
            let rows = touched.0.min(size.1)..touched.1.min(size.1);
            self.to_board(host, &saved, place, rows);
        }
        self.vts[at] = Some(saved);
        result
    }

    /// Copies rows of a pane's picture into the mux picture of its console.
    fn to_board(&mut self, host: u8, pane: &Vt, at: (usize, usize), rows: Range<usize>) {
        let (pitch, limit, width) = (self.pitch(), (self.width, self.height), pane.size.0);
        let board = if host == self.shown {
            self.board.as_mut()
        } else {
            self.vts.get_mut(host as usize).and_then(Option::as_mut).and_then(|v| v.board.as_mut())
        };
        let (Some(board), Some(picture)) = (board, pane.shadow.get(rows.start * width..rows.end * width)) else {
            return;
        };
        blit(board, pitch, limit, picture, width, (at.0, at.1 + rows.start));
    }

    /// Lays a pane's text out for a picture of `size` pixels, keeping the line of the cursor.
    fn reshape(&mut self, size: (usize, usize)) {
        let (old_width, old_height) = (self.width, self.height);
        let old = core::mem::take(&mut self.shadow);
        self.shadow = alloc::vec![self.pixel(self.bg); size.0 * size.1];
        let skipped = (self.cy + 1).saturating_sub(size.1 / 16);
        let count = size.0.min(old_width);
        for y in 0..size.1.min(old_height.saturating_sub(skipped * 16)) {
            let from = (y + skipped * 16) * old_width;
            if let Some(src) = old.get(from..from + count) {
                self.shadow[y * size.0..y * size.0 + count].copy_from_slice(src);
            }
        }
        self.scrolled(skipped);
        self.cy -= skipped;
        (self.width, self.height) = size;
        self.cx = self.cx.min(size.0 / 8 - 1);
        self.row_end = [0; MAX_ROWS];
        self.blank(true);
    }

    /// A pane crashed (red): its picture must be seen, also when its mux is not attached.
    pub(super) fn crashed(&mut self, vt: u8) {
        let host = home(vt);
        if host == self.shown && self.capture.is_some() {
            core::mem::forget(self.capture.take());
        }
        let size = self.pitch() * self.height;
        let background = self.pixel(BLACK);
        self.on(host, |c| {
            if c.board.is_none() {
                c.board = Some(alloc::vec![background; size]);
            }
        });
        if let Some(pane) = self.vts.get_mut(vt as usize).and_then(Option::as_mut)
            && pane.place.is_none()
        {
            pane.place = Some((0, 0));
        }
    }
}

fn is_pane(id: u8) -> bool {
    (CONSOLES..SLOTS).contains(&(id as usize))
}

/// Makes pane `id` of console `home` with an empty picture of `cols` x `rows` cells (not on the screen yet).
pub fn open_pane(id: u8, home: u8, cols: usize, rows: usize) {
    if !is_pane(id) || home as usize >= CONSOLES {
        return;
    }
    HOME[id as usize - CONSOLES].store(home, Ordering::Relaxed);
    let mut c = CONSOLE.lock();
    let mut pane = c.fresh();
    pane.size = (cols.max(1) * 8, rows.max(1) * 16);
    pane.shadow = alloc::vec![c.pixel(BLACK); pane.size.0 * pane.size.1];
    c.vts[id as usize] = Some(pane);
}

/// Forgets pane `id` and its picture (its shell has ended).
pub fn close_pane(id: u8) {
    if is_pane(id) {
        CONSOLE.lock().vts[id as usize] = None;
        super::term::forget(id);
        let _ = MIRRORED.compare_exchange(id, u8::MAX, Ordering::Relaxed, Ordering::Relaxed);
    }
}

/// Puts pane `id` at (col, row) of its console's mux picture with `cols` x `rows` cells, or takes it off (None).
/// A new size lays its text out again; the mux draws the screen again afterwards (`compose`).
pub fn place(id: u8, at: Option<(usize, usize, usize, usize)>) {
    if !is_pane(id) {
        return;
    }
    let mut c = CONSOLE.lock();
    let Some(pane) = c.vts[id as usize].as_mut() else { return };
    pane.place = None;
    let Some((col, row, cols, rows)) = at else { return };
    let size = (cols.max(1) * 8, rows.max(1) * 16);
    if pane.size != size {
        c.on(id, |c| c.reshape(size));
    }
    if let Some(pane) = c.vts[id as usize].as_mut() {
        pane.place = Some((col * 8, row * 16));
    }
}

/// Shows the mux on console `host` (an empty picture until `compose`) or its own picture again (`on` false).
pub fn attach(host: u8, on: bool) {
    if host as usize >= CONSOLES {
        return;
    }
    let mut c = CONSOLE.lock();
    let (size, background) = (c.pitch() * c.height, c.pixel(BLACK));
    c.on(host, |c| {
        c.board = on.then(|| alloc::vec![background; size]);
        if c.capture.is_none() {
            c.restore();
        }
    });
}

/// Draws the mux picture of console `host` again from the pictures of `panes` at their places.
pub fn compose(host: u8, panes: &[u8]) {
    if host as usize >= CONSOLES {
        return;
    }
    let mut c = CONSOLE.lock();
    let (pitch, limit, background) = (c.pitch(), (c.width, c.height), c.pixel(BLACK));
    let taken =
        if host == c.shown { c.board.take() } else { c.vts[host as usize].as_mut().and_then(|v| v.board.take()) };
    let Some(mut board) = taken else { return };
    board.fill(background);
    for &id in panes.iter().filter(|&&id| is_pane(id)) {
        if let Some(pane) = c.vts[id as usize].as_ref()
            && let Some(at) = pane.place
        {
            blit(&mut board, pitch, limit, &pane.shadow, pane.size.0, at);
        }
    }
    if host == c.shown {
        c.board = Some(board);
        if c.capture.is_none() && c.view == 0 {
            let height = c.height;
            c.show(height);
        }
    } else if let Some(v) = c.vts[host as usize].as_mut() {
        v.board = Some(board);
    }
}

/// Writes `text` at cell (col, row) of the mux picture of console `host` (the status line, the borders), clipped
/// to the screen; it does not touch any pane or the console's own picture.
pub fn paint(host: u8, col: usize, row: usize, text: &str, fg: u32, bg: u32) {
    if host as usize >= CONSOLES {
        return;
    }
    let mut c = CONSOLE.lock();
    let live = host == c.shown && c.capture.is_none() && c.view == 0 && !c.fb.is_null() && !c.offscreen();
    let (fg, bg, pitch, limit) = (c.pixel(fg), c.pixel(bg), c.pitch(), (c.width, c.height));
    let taken =
        if host == c.shown { c.board.take() } else { c.vts[host as usize].as_mut().and_then(|v| v.board.take()) };
    let Some(mut board) = taken else { return };
    let mut x0 = col * 8;
    for ch in text.chars() {
        let g = crate::text::glyph(ch);
        if g.cells == 0 || x0 + g.cells * 8 > limit.0 {
            continue;
        }
        for y in 0..16 {
            let py = row * 16 + y;
            if py >= limit.1 {
                break;
            }
            for x in 0..g.cells * 8 {
                let value = if g.pixel(x, y) { fg } else { bg };
                if let Some(p) = board.get_mut(py * pitch + x0 + x) {
                    *p = value;
                }
                if live {
                    c.poke(x0 + x, py, value);
                }
            }
        }
        x0 += g.cells * 8;
    }
    if host == c.shown {
        c.board = Some(board);
    } else if let Some(v) = c.vts[host as usize].as_mut() {
        v.board = Some(board);
    }
}

/// Shift+PgUp and Shift+PgDn on a pane: its scrollback, in its place on the screen.
pub fn scroll_pane(id: u8, lines: isize) {
    if !is_pane(id) {
        return;
    }
    CONSOLE.lock().on(id, |c| {
        if c.window.is_none() || c.shadow.is_empty() {
            return;
        }
        let view = (c.pane_view as isize).saturating_add(lines).clamp(0, c.back.len() as isize) as usize;
        if view != c.pane_view {
            c.pane_view = view;
            c.show_back(view);
        }
    });
}

/// The output of pane `id` also goes to the serial port and the test log (None: of no pane).
pub fn mirror(id: Option<u8>) {
    MIRRORED.store(id.unwrap_or(u8::MAX), Ordering::Relaxed);
}

/// The size of pane `id` in cells (columns, rows), if it is open.
pub fn pane_size(id: u8) -> Option<(usize, usize)> {
    let c = CONSOLE.lock();
    c.vts.get(id as usize).and_then(Option::as_ref).filter(|_| is_pane(id)).map(|p| (p.size.0 / 8, p.size.1 / 16))
}
