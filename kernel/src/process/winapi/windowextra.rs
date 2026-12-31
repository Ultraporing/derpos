//! What a new window gets besides its picture: the bars of its style and, for a sizing frame, `WM_GETMINMAXINFO`,
//! whose answer is read when the program next asks for a message.

use super::*;
use crate::gui::native;
use crate::gui::native_place::{self as place, lparam_pair};
use crate::gui::native_scroll::Bar;

const WS_HSCROLL: u64 = 0x10_0000;
const WS_VSCROLL: u64 = 0x20_0000;
pub(super) const WM_GETMINMAXINFO: u64 = 0x24;
/// `MINMAXINFO`: five points; the last two are the smallest and the largest size of the window.
const INFO: u64 = 40;
/// SM_CXMINTRACK, SM_CYMINTRACK, SM_CXMAXTRACK, SM_CYMAXTRACK of the one screen.
const DEFAULTS: [i32; 10] = [0, 0, 1280, 800, 0, 0, 136, 39, 1292, 812];

pub(super) fn add_bars(id: u32, style: u64) {
    native::with(id, |w| {
        for (bar, bit) in [WS_HSCROLL, WS_VSCROLL].into_iter().enumerate() {
            if style & bit != 0 {
                w.ext.bars[bar] = Some(Bar::default());
            }
        }
    });
}

impl Process {
    /// The `MINMAXINFO` for `WM_GETMINMAXINFO` of window `id`, filled with the defaults: the program's address of it.
    pub(super) fn ask_limits(&mut self, id: u32) -> Option<u64> {
        let at = self.heap_alloc(INFO);
        if at == 0 {
            return None;
        }
        let bytes: Vec<u8> = DEFAULTS.iter().flat_map(|v| v.to_le_bytes()).collect();
        self.copy_out(at, &bytes).ok()?;
        native::with(id, |w| w.ext.minmax_at = at);
        Some(if self.win32.is_some() { at - BASE } else { at })
    }

    /// Takes what the window procedures have written since; a window that is outside its limits is brought inside.
    pub(super) fn read_limits(&mut self) {
        let thread = task::current_tid();
        let mut asked = Vec::new();
        native::of_process(self.id as u32, |w| {
            if w.thread == thread && w.ext.minmax_at != 0 {
                asked.push((w.id, core::mem::take(&mut w.ext.minmax_at)));
            }
        });
        for (id, at) in asked {
            let info: [i32; 10] = core::array::from_fn(|n| self.peek32(at + n as u64 * 4) as i32);
            if info[6..] != DEFAULTS[6..] {
                // a largest size the program left alone limits nothing
                let largest = |n: usize| if info[n] == DEFAULTS[n] { i32::MAX } else { info[n] };
                apply(id, [info[6], info[7], largest(8), largest(9)]);
            }
        }
    }
}

/// Window sizes (with the frame) as client sizes.
fn apply(id: u32, [min_w, min_h, max_w, max_h]: [i32; 4]) {
    let Some(((border, top), width, height)) = native::peek(id, |w| (place::frame(w), w.width, w.height)) else {
        return;
    };
    let inner = |outer: i32, frame: i32| (native::near(outer) - frame).clamp(16, 4096);
    let min = (inner(min_w, 2 * border), inner(min_h, top + border));
    let max = (inner(max_w, 2 * border).max(min.0), inner(max_h, top + border).max(min.1));
    native::with(id, |w| w.ext.limits = Some([min.0, min.1, max.0, max.1]));
    let (to_w, to_h) = (width.clamp(min.0, max.0), height.clamp(min.1, max.1));
    if (to_w, to_h) != (width, height) && place::resize(id, to_w, to_h) {
        native::with(id, |w| w.place.moved = true);
        if let Some((width, height)) = native::peek(id, |w| w.client()) {
            native::post_latest(id, native::WM_SIZE, 0, lparam_pair(width, height));
        }
    }
}
