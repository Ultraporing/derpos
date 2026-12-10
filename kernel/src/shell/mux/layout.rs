//! The layout of a mux window: a tree of splits whose leaves are panes. A split halves its rectangle side by side
//! or one above the other, with one column or row between the halves for the border. Rectangles are in text cells:
//! (column, row, columns, rows).

use crate::text;
use alloc::boxed::Box;
use alloc::vec::Vec;

pub type Rect = (usize, usize, usize, usize);

/// The smallest pane a split may leave.
pub const MIN_COLS: usize = 10;
pub const MIN_ROWS: usize = 2;

pub enum Node {
    Pane(u8),
    /// `side`: the halves side by side (a vertical border), else one above the other.
    Split {
        side: bool,
        first: Box<Node>,
        second: Box<Node>,
    },
}

/// The sizes of the two halves of `len` cells with one cell for the border between them.
fn halves(len: usize) -> (usize, usize) {
    let first = len.saturating_sub(1) / 2;
    (first, len.saturating_sub(1 + first))
}

/// The rectangles of the two halves of `area`.
pub fn split_rect(area: Rect, side: bool) -> (Rect, Rect) {
    let (x, y, w, h) = area;
    if side {
        let (a, b) = halves(w);
        ((x, y, a, h), (x + a + 1, y, b, h))
    } else {
        let (a, b) = halves(h);
        ((x, y, w, a), (x, y + a + 1, w, b))
    }
}

/// May `area` be split this way and leave two panes of a usable size?
pub fn fits(area: Rect, side: bool) -> bool {
    let (first, second) = split_rect(area, side);
    [first, second].iter().all(|r| r.2 >= MIN_COLS && r.3 >= MIN_ROWS)
}

impl Node {
    /// The panes in the order they are laid out.
    pub fn panes(&self, out: &mut Vec<u8>) {
        match self {
            Node::Pane(id) => out.push(*id),
            Node::Split { first, second, .. } => {
                first.panes(out);
                second.panes(out);
            }
        }
    }

    /// Every pane with its rectangle in `area`.
    pub fn rects(&self, area: Rect, out: &mut Vec<(u8, Rect)>) {
        match self {
            Node::Pane(id) => out.push((*id, area)),
            Node::Split { side, first, second } => {
                let (a, b) = split_rect(area, *side);
                first.rects(a, out);
                second.rects(b, out);
            }
        }
    }

    /// Splits pane `target`: it keeps the first half, `new` gets the second. False if `target` is not here.
    pub fn split(&mut self, target: u8, new: u8, side: bool) -> bool {
        match self {
            Node::Pane(id) if *id == target => {
                let old = core::mem::replace(self, Node::Pane(0));
                *self = Node::Split { side, first: Box::new(old), second: Box::new(Node::Pane(new)) };
                true
            }
            Node::Pane(_) => false,
            Node::Split { first, second, .. } => first.split(target, new, side) || second.split(target, new, side),
        }
    }

    /// The tree without pane `target`: its sibling takes the place of their split. None if nothing is left.
    pub fn remove(self, target: u8) -> Option<Node> {
        match self {
            Node::Pane(id) if id == target => None,
            Node::Pane(_) => Some(self),
            Node::Split { side, first, second } => match (first.remove(target), second.remove(target)) {
                (Some(a), Some(b)) => Some(Node::Split { side, first: Box::new(a), second: Box::new(b) }),
                (one, other) => one.or(other),
            },
        }
    }
}

/// Overlap of the spans [a, a + la) and [b, b + lb).
fn overlap(a: usize, la: usize, b: usize, lb: usize) -> usize {
    (a + la).min(b + lb).saturating_sub(a.max(b))
}

/// The pane next to `from` in the direction of an arrow key: the nearest one on that side that shares rows
/// (left, right) or columns (up, down) with it, the one sharing the most first.
pub fn neighbour(rects: &[(u8, Rect)], from: u8, arrow: char) -> Option<u8> {
    let &(_, (x, y, w, h)) = rects.iter().find(|(id, _)| *id == from)?;
    rects
        .iter()
        .filter(|(id, _)| *id != from)
        .filter_map(|&(id, (cx, cy, cw, ch))| {
            let (distance, shared) = match arrow {
                text::LEFT if cx + cw <= x => (x - (cx + cw), overlap(y, h, cy, ch)),
                text::RIGHT if cx >= x + w => (cx - (x + w), overlap(y, h, cy, ch)),
                text::UP if cy + ch <= y => (y - (cy + ch), overlap(x, w, cx, cw)),
                text::DOWN if cy >= y + h => (cy - (y + h), overlap(x, w, cx, cw)),
                _ => return None,
            };
            (shared > 0).then_some((distance, usize::MAX - shared, id))
        })
        .min()
        .map(|(_, _, id)| id)
}

/// The character of a border cell from which of its neighbours are border cells too (up, down, left, right).
pub fn border_char(up: bool, down: bool, left: bool, right: bool) -> char {
    match (up || down, left || right) {
        (true, false) | (false, false) => '│',
        (false, true) => '─',
        (true, true) => match (up, down, left, right) {
            (false, true, _, _) => '┬',
            (true, false, _, _) => '┴',
            (_, _, false, true) => '├',
            (_, _, true, false) => '┤',
            _ => '┼',
        },
    }
}

/// Checks for `selftest`: splitting, removing, rectangles that never overlap and stay inside, arrow moves.
pub fn selftest() -> bool {
    let mut root = Node::Pane(6);
    let area = (0, 0, 80, 24);
    let ok_split = root.split(6, 7, true) && root.split(7, 8, false) && !root.split(9, 10, true);
    let mut rects = Vec::new();
    root.rects(area, &mut rects);
    let inside = rects.iter().all(|&(_, (x, y, w, h))| x + w <= 80 && y + h <= 24 && w > 0 && h > 0);
    let apart = rects.iter().enumerate().all(|(i, a)| {
        rects[i + 1..]
            .iter()
            .all(|b| overlap(a.1.0, a.1.2, b.1.0, b.1.2) == 0 || overlap(a.1.1, a.1.3, b.1.1, b.1.3) == 0)
    });
    let moves = neighbour(&rects, 6, text::RIGHT).is_some()
        && neighbour(&rects, 7, text::DOWN) == Some(8)
        && neighbour(&rects, 8, text::UP) == Some(7)
        && neighbour(&rects, 6, text::LEFT).is_none();
    let rest = root.remove(7);
    let mut left = Vec::new();
    if let Some(r) = &rest {
        r.panes(&mut left);
    }
    ok_split && inside && apart && moves && left == [6, 8] && !fits((0, 0, 15, 24), true) && fits(area, false)
}
