//! What a program's window keeps besides its controls and its picture: its own scroll bars (native_scroll.rs) and the
//! limits of its size (`WM_GETMINMAXINFO`).

use super::native::Native;
use super::native_scroll::{Bar, Drag, WIDTH};

#[derive(Clone, Copy, Default)]
pub struct Ext {
    /// The bars of `WS_HSCROLL` and `WS_VSCROLL`, while they are shown.
    pub bars: [Option<Bar>; 2],
    /// The thumb the mouse holds, of a bar of the window or of a scroll bar control.
    pub drag: Option<Drag>,
    /// The bar whose arrow or page the button is on: its release ends the scrolling.
    pub held: Option<usize>,
    /// The button (`MK_` bit) whose press began on a scroll bar: its drag and release are not the program's.
    pub captured: u64,
    /// The smallest and the largest client area the program allows: width, height, width, height.
    pub limits: Option<[i32; 4]>,
    /// The program's `MINMAXINFO`, still to be read after its window procedure had it.
    pub minmax_at: u64,
}

impl Native {
    /// The client area: the surface without the scroll bars at its right and lower edge.
    pub fn client(&self) -> (i32, i32) {
        let [horizontal, vertical] = self.ext.bars.map(|bar| if bar.is_some() { WIDTH } else { 0 });
        ((self.width - vertical).max(0), (self.height - horizontal).max(0))
    }
}
