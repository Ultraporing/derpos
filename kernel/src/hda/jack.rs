//! Headphone detection: while headphones are plugged in, the built-in speakers are switched off.
//!
//! The driver talks to the codecs through the immediate command interface, which has no ring for unsolicited
//! responses (the codec's "jack changed" messages arrive in the RIRB only). So the mixer thread looks at the
//! headphone pins' presence bit itself (pin sense, verb F09) about twice a second while sound plays; that costs one
//! codec command per headphone pin, outside the mixing.

use super::codec::Graph;
use super::paths::Path;
use super::{HDA, Hda};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

/// How often the pins are looked at, in timer ticks (10 ms).
const PERIOD_TICKS: u64 = 50;
static NEXT: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
pub(super) struct Jacks {
    /// (codec address, pin) of headphone jacks that can sense a plug, and of the speakers they switch off.
    headphones: Vec<(u32, u8)>,
    speakers: Vec<(u32, u8, u32)>,
    plugged: bool,
}

impl Jacks {
    pub fn find(graphs: &[Graph], outputs: &[(usize, Path)]) -> Jacks {
        let mut jacks = Jacks::default();
        for (g, path) in outputs {
            let graph = &graphs[*g];
            let Some(pin) = graph.get(path.pin()) else { continue };
            match pin.device() {
                2 if pin.presence_detect() && pin.connectivity() != 2 => jacks.headphones.push((graph.addr, pin.nid)),
                1 => jacks.speakers.push((graph.addr, pin.nid, pin.pin_caps)),
                _ => {}
            }
        }
        jacks
    }

    /// There is something to watch: a headphone jack that senses and a speaker to switch.
    pub fn watched(&self) -> bool {
        !self.headphones.is_empty() && !self.speakers.is_empty()
    }
}

impl Hda {
    fn poll_jacks(&mut self) {
        if !self.jacks.watched() {
            return;
        }
        let plugged = self.jacks.headphones.iter().any(|&(addr, nid)| self.verb_at(addr, nid, 0xF09, 0) >> 31 != 0);
        if plugged == self.jacks.plugged {
            return;
        }
        self.jacks.plugged = plugged;
        for &(addr, nid, _) in &self.jacks.speakers {
            if let Some(pin) = self.graphs.iter().find(|g| g.addr == addr).and_then(|g| g.get(nid).map(|p| (g, p))) {
                self.set_pin_output(pin.0, pin.1, !plugged);
            }
        }
        crate::println!(
            "sound: headphones {}",
            if plugged { "plugged in, speakers off" } else { "unplugged, speakers on" }
        );
    }
}

/// Called by the mixer thread every round; looks at the jacks every `PERIOD_TICKS`.
pub(super) fn poll() {
    let now = crate::cpu::ticks();
    if now < NEXT.load(Ordering::Relaxed) {
        return;
    }
    NEXT.store(now + PERIOD_TICKS, Ordering::Relaxed);
    if let Some(h) = HDA.lock().as_mut() {
        h.poll_jacks();
    }
}
