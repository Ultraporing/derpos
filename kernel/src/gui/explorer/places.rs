//! The file explorer's places sidebar: every volume the kernel found with its file system, whether it is
//! mounted, and an eject button. Volumes that cannot be mounted (locked, unsupported) are greyed out.

use crate::files::Place;
use crate::gui::draw::{BLACK, Canvas, Rect};
use crate::gui::widgets::{BAR_WIDTH, Scrollbar, View};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

pub const SIDEBAR: i32 = 176;
const HEAD: i32 = 22;
const ROW: i32 = 36;
const FOOT: i32 = 26;

/// What a click on the sidebar hit.
pub enum Hit {
    Place(usize),
    Eject(usize),
    ReadWrite,
}

pub struct Places {
    pub list: Vec<Place>,
    probed: Option<u32>,  // block::generation() of the list
    pub read_write: bool, // the checkbox: the next mount is writable
    scroll: usize,
    bar: Scrollbar,
}

impl Places {
    pub fn new() -> Places {
        Places { list: Vec::new(), probed: None, read_write: false, scroll: 0, bar: Scrollbar::new() }
    }

    pub fn is_probed(&self) -> bool {
        self.probed.is_some()
    }

    /// The list is out of date (a volume was unlocked or locked): the next `probe` looks again.
    pub fn forget(&mut self) {
        self.probed = None;
    }

    /// Looks at the volumes again when a disk came or went (`generation`).
    pub fn probe(&mut self, generation: u32, list: impl FnOnce() -> Vec<Place>) {
        if self.probed != Some(generation) {
            self.probed = Some(generation);
            self.list = list();
            if crate::gui::trace::on() {
                let shown: Vec<String> = self
                    .list
                    .iter()
                    .map(|p| {
                        format!(
                            "{}={}{}",
                            p.name,
                            p.title,
                            if p.ident.holds_system() { " (boot, no eject)" } else { "" }
                        )
                    })
                    .collect();
                crate::gui::trace::line(&format!("gui: places {}", shown.join(", ")));
            }
        }
    }

    fn visible(side: Rect) -> usize {
        ((side.h - HEAD - FOOT) / ROW).max(1) as usize
    }

    fn row(side: Rect, n: usize) -> Rect {
        Rect::new(side.x, side.y + HEAD + n as i32 * ROW, side.w, ROW)
    }

    fn eject(side: Rect, n: usize) -> Rect {
        let r = Self::row(side, n);
        Rect::new(r.x + r.w - 50, r.y + 2, 46, 18)
    }

    fn checkbox(side: Rect) -> Rect {
        Rect::new(side.x + 6, side.y + side.h - FOOT + 6, 13, 13)
    }

    /// The scroll bar's place: right of the rows, between the header and the footer, left of the divider line.
    fn bar_rect(side: Rect) -> Rect {
        Scrollbar::at_right(Rect::new(side.x, side.y + HEAD, side.w - 1, (side.h - HEAD - FOOT).max(0)))
    }

    fn view(&self, side: Rect) -> View {
        View::new(self.list.len(), Self::visible(side), self.scroll)
    }

    /// The sidebar as far as the rows reach: the scroll bar takes its width when there are more places than fit.
    fn inner(&self, side: Rect) -> Rect {
        let bar = if self.view(side).scrollable() { BAR_WIDTH } else { 0 };
        Rect::new(side.x, side.y, side.w - bar, side.h)
    }

    /// The first place shown (kept inside the list when volumes went away).
    fn top(&self, side: Rect) -> usize {
        self.view(side).at()
    }

    /// A press on the scroll bar: true if it hit it (the view moved, or the thumb is held).
    pub fn press_bar(&mut self, side: Rect, x: i32, y: i32) -> bool {
        match self.bar.press(Self::bar_rect(side), self.view(side), x, y) {
            Some(top) => {
                self.scroll = top;
                true
            }
            None => false,
        }
    }

    pub fn drag_bar(&mut self, side: Rect, y: i32) -> bool {
        let Some(top) = self.bar.drag(Self::bar_rect(side), self.view(side), y) else { return false };
        self.scroll = top;
        true
    }

    pub fn release_bar(&mut self) {
        self.bar.release();
    }

    pub fn wheel(&mut self, side: Rect, steps: i32) {
        self.scroll = self.view(side).wheel(steps);
    }

    pub fn hit(&self, side: Rect, mounted: Option<&str>, x: i32, y: i32) -> Option<Hit> {
        if !side.contains(x, y) {
            return None;
        }
        let foot = Rect::new(side.x, side.y + side.h - FOOT, side.w, FOOT);
        if foot.contains(x, y) {
            return Some(Hit::ReadWrite);
        }
        let (rows, top) = (self.inner(side), self.top(side));
        for n in top..(top + Self::visible(side)).min(self.list.len()) {
            let shown = n - top;
            // the volume the system started from has no Eject
            let ejectable = mounted == Some(self.list[n].name.as_str()) && !self.list[n].ident.holds_system();
            if ejectable && Self::eject(rows, shown).contains(x, y) {
                return Some(Hit::Eject(n));
            }
            if Self::row(rows, shown).contains(x, y) {
                return Some(Hit::Place(n));
            }
        }
        None
    }

    /// Size as the shell shows it, in a form that fits the row.
    fn size(mib: u64) -> String {
        if mib >= 10240 { format!("{} GiB", mib / 1024) } else { format!("{mib} MiB") }
    }

    pub fn draw(&self, canvas: &mut Canvas, side: Rect, mounted: Option<(&str, bool)>, pointer: (i32, i32)) {
        canvas.fill(side, 0xE6E9EE);
        canvas.fill(Rect::new(side.x + side.w - 1, side.y, 1, side.h), 0x808080);
        canvas.fill(Rect::new(side.x, side.y, side.w - 1, HEAD), 0xD8D8D8);
        canvas.label(side.x + 6, side.y + 3, crate::i18n::tr(crate::i18n::T::Places), 10, BLACK);
        if self.list.is_empty() {
            canvas.label(side.x + 6, side.y + HEAD + 4, "no volumes found", 23, 0x606060);
        }
        let (rows, top) = (self.inner(side), self.top(side));
        for n in top..(top + Self::visible(side)).min(self.list.len()) {
            let (place, r) = (&self.list[n], Self::row(rows, n - top));
            let is_mounted = mounted.is_some_and(|m| m.0 == place.name);
            // a locked LUKS volume is not greyed: a click asks for its passphrase
            let locked = place.refusal.is_some() && place.encrypted.is_none();
            let hover = r.contains(pointer.0, pointer.1) && !locked;
            canvas.fill(
                Rect::new(r.x, r.y, r.w - 1, r.h),
                if is_mounted {
                    0xC8E4C8
                } else if hover {
                    0xCCDDF4
                } else {
                    0xE6E9EE
                },
            );
            let ink = if locked { 0x909090 } else { BLACK };
            let ejectable = is_mounted && !place.ident.holds_system();
            let head = format!("{} {}", place.title, place.fs);
            let cols = if ejectable { (r.w - 60) / 8 } else { (r.w - 12) / 8 };
            canvas.label(r.x + 6, r.y + 2, &head, cols, ink);
            // the id stays visible: the second line starts with it when the name is another
            let id = if place.title == place.name { String::new() } else { format!("{} ", place.name) };
            let state = match (is_mounted, &place.refusal) {
                (true, _) => {
                    if mounted.is_some_and(|m| m.1) {
                        "read-write"
                    } else {
                        "read-only"
                    }
                }
                (false, _) if place.encrypted == Some(false) => "locked",
                (false, Some(reason)) => reason,
                (false, None) if place.encrypted == Some(true) => "unlocked",
                (false, None) => "unmounted",
            };
            let room = ((r.w - 12) / 8) as usize;
            // id, size and state; the size goes first when they do not fit (Properties shows it), a reason has no size
            let with_size = format!("{id}{} {state}", Self::size(place.mib));
            let note = if place.refusal.is_none() && with_size.chars().count() <= room {
                with_size
            } else {
                format!("{id}{state}")
            };
            canvas.label(r.x + 6, r.y + 18, &note, room as i32, if locked { 0xA08080 } else { 0x606060 });
            if ejectable {
                canvas.button(Self::eject(rows, n - top), "Eject", 0xF0F0F0);
            }
        }
        if self.view(side).scrollable() {
            self.bar.draw(canvas, Self::bar_rect(side), self.view(side), pointer);
        }
        let foot = Rect::new(side.x, side.y + side.h - FOOT, side.w - 1, FOOT);
        canvas.fill(foot, 0xD8D8D8);
        let b = Self::checkbox(side);
        canvas.fill(b, 0xFFFFFF);
        canvas.frame(b, 0x606060);
        if self.read_write {
            canvas.fill(Rect::new(b.x + 3, b.y + 3, 7, 7), 0xC02020);
        }
        canvas.label(
            b.x + 20,
            foot.y + 5,
            crate::i18n::tr(crate::i18n::T::MountReadWrite),
            22,
            if self.read_write { 0xC02020 } else { BLACK },
        );
    }
}
