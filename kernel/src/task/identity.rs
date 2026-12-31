//! The identity map for the thread that needs it: code that takes physical addresses for pointers (the firmware's
//! runtime services, the Linux driver modules). No program's memory is reachable meanwhile, and nobody else gets it.

use super::rq::with_local;
use super::{kernel_root, load_root};
use crate::paging;

/// While one of these lives, the calling thread runs on the identity root, also after it slept or was preempted.
pub struct IdentityMap {
    before: bool,
}

/// Sets the running thread's wish and loads the tables that go with it, both under the queue's lock.
fn set(wanted: bool) -> bool {
    with_local(|rq, _| {
        // SAFETY: the running thread of this CPU, whose queue is locked
        let current = unsafe { &mut *rq.current };
        let before = core::mem::replace(&mut current.identity, wanted);
        let own = current.user.as_deref().map_or_else(kernel_root, |user| user.root);
        load_root(if wanted { paging::identity_root() } else { own });
        before
    })
    .expect("no scheduler yet")
}

impl IdentityMap {
    pub fn enter() -> IdentityMap {
        IdentityMap { before: set(true) }
    }
}

impl Drop for IdentityMap {
    fn drop(&mut self) {
        set(self.before);
    }
}
