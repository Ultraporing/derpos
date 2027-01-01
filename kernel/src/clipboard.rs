//! The clipboard: one text, shared by the desktop's editor and terminals, the controls and the clipboard functions of
//! Windows programs, and Linux programs through the Wayland server.

use crate::sync::Lock;
use alloc::string::String;
use alloc::sync::Arc;
use core::sync::atomic::{AtomicU64, Ordering};

/// The most bytes kept; longer text is cut.
pub const MOST: usize = 1 << 20;

static TEXT: Lock<Option<Arc<String>>> = Lock::new(None);
static CHANGES: AtomicU64 = AtomicU64::new(0);

/// Replaces the text (an empty one empties the clipboard). The answer is `generation` after it.
pub fn set(mut text: String) -> u64 {
    if text.len() > MOST {
        let end = (0..=MOST).rev().find(|&i| text.is_char_boundary(i)).unwrap_or(0);
        text.truncate(end);
    }
    let text = (!text.is_empty()).then(|| Arc::new(text));
    let old = core::mem::replace(&mut *TEXT.lock(), text);
    drop(old);
    CHANGES.fetch_add(1, Ordering::AcqRel) + 1
}

pub fn get() -> Option<Arc<String>> {
    TEXT.lock().clone()
}

/// Counts the changes.
pub fn generation() -> u64 {
    CHANGES.load(Ordering::Acquire)
}
