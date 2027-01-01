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
pub fn set(text: String) -> u64 {
    replace(None, text).unwrap_or_else(generation)
}

/// Like `set`, unless something was copied since `since` (`generation` then).
pub fn set_if(since: u64, text: String) -> Option<u64> {
    replace(Some(since), text)
}

fn replace(since: Option<u64>, mut text: String) -> Option<u64> {
    if text.len() > MOST {
        let end = (0..=MOST).rev().find(|&i| text.is_char_boundary(i)).unwrap_or(0);
        text.truncate(end);
    }
    let text = (!text.is_empty()).then(|| Arc::new(text));
    // counted under the lock, so that the comparison and the change are one
    let mut held = TEXT.lock();
    if since.is_some_and(|since| since != generation()) {
        return None;
    }
    let old = core::mem::replace(&mut *held, text);
    let now = CHANGES.fetch_add(1, Ordering::AcqRel) + 1;
    drop(held);
    drop(old);
    Some(now)
}

pub fn get() -> Option<Arc<String>> {
    TEXT.lock().clone()
}

/// Counts the changes.
pub fn generation() -> u64 {
    CHANGES.load(Ordering::Acquire)
}

/// A text that arrives late does not replace a newer one. Leaves the clipboard as it was.
pub fn selftest() -> bool {
    let kept = get();
    let asked = generation();
    let newer = set(String::from("newer"));
    let stale = set_if(asked, String::from("stale")).is_none() && get().is_some_and(|t| *t == "newer");
    let fresh = set_if(newer, String::from("fresh")).is_some();
    set(kept.map_or_else(String::new, |t| String::clone(&t)));
    stale && fresh
}
