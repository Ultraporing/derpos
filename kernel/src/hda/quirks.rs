//! Known codecs: a name for `sound` and fixes for boards whose firmware describes the codec wrongly or that need
//! something the generic setup does not do. Entries come from datasheets and own measurements only (no code or tables
//! from other drivers). A fix changes the graph before the paths are searched, or is applied after the setup.

use super::Hda;
use super::codec::Graph;

/// What a quirk changes.
#[allow(dead_code)] // the kinds are there for boards that need them; not every one is used by an entry yet
pub enum Fix {
    /// Replace a pin's default configuration (a pin the firmware marked wrongly).
    PinConfig { nid: u8, config: u32 },
    /// Drive GPIO pins high after the setup (an external amplifier switched by a GPIO instead of EAPD): mask.
    Gpio(u8),
    /// Leave a pin alone (for example a pin wired to nothing although the firmware says otherwise).
    Ignore(u8),
}

pub struct Quirk {
    /// Vendor and device id; `mask` selects the bits that must match (0xFFFF0000: the whole vendor).
    pub id: u32,
    pub mask: u32,
    pub name: &'static str,
    pub fixes: &'static [Fix],
}

/// The most specific entries first.
pub const QUIRKS: &[Quirk] = &[
    Quirk { id: 0x1AF4_0000, mask: 0xFFFF_0000, name: "QEMU", fixes: &[] },
    Quirk { id: 0x10EC_0000, mask: 0xFFFF_0000, name: "Realtek", fixes: &[] },
    Quirk { id: 0x14F1_0000, mask: 0xFFFF_0000, name: "Conexant", fixes: &[] },
    Quirk { id: 0x111D_0000, mask: 0xFFFF_0000, name: "IDT", fixes: &[] },
    Quirk { id: 0x8384_0000, mask: 0xFFFF_0000, name: "SigmaTel", fixes: &[] },
    Quirk { id: 0x11D4_0000, mask: 0xFFFF_0000, name: "Analog Devices", fixes: &[] },
    Quirk { id: 0x1106_0000, mask: 0xFFFF_0000, name: "VIA", fixes: &[] },
    Quirk { id: 0x13F6_0000, mask: 0xFFFF_0000, name: "C-Media", fixes: &[] },
    Quirk { id: 0x1102_0000, mask: 0xFFFF_0000, name: "Creative", fixes: &[] },
    Quirk { id: 0x434D_0000, mask: 0xFFFF_0000, name: "C-Media", fixes: &[] },
    // HDMI/DisplayPort audio of graphics chips: digital pins only, never chosen for the analog paths
    Quirk { id: 0x8086_0000, mask: 0xFFFF_0000, name: "Intel HDMI", fixes: &[] },
    Quirk { id: 0x1002_0000, mask: 0xFFFF_0000, name: "AMD HDMI", fixes: &[] },
    Quirk { id: 0x10DE_0000, mask: 0xFFFF_0000, name: "NVIDIA HDMI", fixes: &[] },
];

fn find(id: u32) -> Option<&'static Quirk> {
    QUIRKS.iter().find(|q| id & q.mask == q.id & q.mask)
}

pub fn name(id: u32) -> Option<&'static str> {
    find(id).map(|q| q.name)
}

/// Fixes that change the graph (before the paths are searched).
pub fn apply(graph: &mut Graph) {
    let Some(quirk) = find(graph.id) else { return };
    for fix in quirk.fixes {
        match *fix {
            Fix::PinConfig { nid, config } => {
                if let Some(w) = graph.widgets.iter_mut().find(|w| w.nid == nid) {
                    w.config = config;
                }
            }
            Fix::Ignore(nid) => {
                if let Some(w) = graph.widgets.iter_mut().find(|w| w.nid == nid) {
                    w.config = 1 << 30; // "nothing connected"
                }
            }
            Fix::Gpio(_) => {}
        }
    }
}

impl Hda {
    /// Fixes applied to the codec after the setup.
    pub(super) fn apply_late(&self, graph: &Graph) {
        let Some(quirk) = find(graph.id) else { return };
        for fix in quirk.fixes {
            if let Fix::Gpio(mask) = *fix {
                let mask = mask as u32;
                // enable, direction output, data high
                self.verb_at(graph.addr, graph.group, 0x716, mask);
                self.verb_at(graph.addr, graph.group, 0x717, mask);
                self.verb_at(graph.addr, graph.group, 0x715, mask);
            }
        }
    }
}
