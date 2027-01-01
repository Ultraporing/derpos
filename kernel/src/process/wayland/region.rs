//! `wl_region`: rectangles added and taken away. Only the input region of a surface matters to the server.

use alloc::vec::Vec;

/// The rectangles kept of one region; more make it everything, as an unset region is.
const RECTANGLES: usize = 64;

#[derive(Clone, Default)]
pub struct Region {
    /// (added, x, y, width, height), in the order of the requests.
    parts: Vec<(bool, i32, i32, i32, i32)>,
    everything: bool,
}

impl Region {
    pub fn change(&mut self, add: bool, [x, y, width, height]: [i32; 4]) {
        if self.parts.len() >= RECTANGLES {
            (self.everything, self.parts) = (true, Vec::new());
        }
        if !self.everything && width > 0 && height > 0 {
            self.parts.push((add, x, y, width, height));
        }
    }

    pub fn contains(&self, x: i32, y: i32) -> bool {
        let inside = |&(_, left, top, w, h): &(bool, i32, i32, i32, i32)| {
            x >= left
                && y >= top
                && i64::from(x) < i64::from(left) + i64::from(w)
                && i64::from(y) < i64::from(top) + i64::from(h)
        };
        self.everything || self.parts.iter().rev().find(|p| inside(p)).is_some_and(|p| p.0)
    }
}
