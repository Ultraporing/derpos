//! Commands typed by DerpOS itself: the lines of `/autorun.txt` on the boot volume, at most 4 KiB. The shell takes
//! them like keys; what is left when `gui` starts is typed into the desktop's terminal. Whoever can write that
//! volume can replace the kernel too, and the lines get no more rights than typed ones.

use crate::sync::Mutex;
use alloc::collections::VecDeque;

static PENDING: Mutex<VecDeque<char>> = Mutex::new(VecDeque::new());

pub fn load(text: &[u8]) {
    let mut pending = PENDING.lock();
    let printable = |&&b: &&u8| b == b'\n' || (b' '..0x7F).contains(&b);
    pending.extend(text.iter().take(4096).filter(printable).map(|&b| b as char));
}

pub fn next() -> Option<char> {
    PENDING.lock().pop_front()
}
