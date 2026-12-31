//! The `WM_NOTIFY` of tab controls and list views: queued with what its structure has to say; the structure itself is
//! written into the program's memory when the program takes the message (winapi/notifycalls.rs).

use super::native::{Event, Native};

pub const WM_NOTIFY: u32 = 0x004E;
pub const NM_CLICK: i32 = -2;
pub const NM_DBLCLK: i32 = -3;
pub const NM_SETFOCUS: i32 = -7;
pub const NM_KILLFOCUS: i32 = -8;

/// `NMHDR`, and for a list view the rest of `NMLISTVIEW`.
#[derive(Clone, Copy, Default)]
pub struct Notify {
    pub from: u64,
    pub id: u64,
    pub code: i32,
    pub item: i32,
    pub subitem: i32,
    pub new_state: u32,
    pub old_state: u32,
    pub changed: u32,
    pub point: (i32, i32),
    pub param: u64,
}

/// Queues `notify` for control `index`; the sender and the code's home are filled in here.
pub fn send(w: &mut Native, index: usize, code: i32, notify: Notify) {
    let Some(child) = w.children.get(index) else { return };
    let notify = Notify { from: child.handle, id: child.control, code, ..notify };
    if w.events.len() < 256 {
        let mut event = Event::new(WM_NOTIFY, child.control, 0);
        event.notify = Some(notify);
        w.events.push_back(event);
        crate::task::wake(crate::task::message_key(w.owner));
    }
}
