//! The widget graph of one HDA codec, read generically: the audio function group, every widget with its
//! capabilities, the pins with their default configuration, the amplifier capabilities and the connection lists.
//! Everything the codec answers is untrusted: counts are bounded, connection lists are cut at `MAX_CONNECTIONS`,
//! ranges are limited and every node a list names must be a widget of the same group.

use super::Hda;
use alloc::vec::Vec;

/// Widget types (bits 23:20 of the widget capabilities).
pub const OUTPUT: u8 = 0;
pub const INPUT: u8 = 1;
pub const MIXER: u8 = 2;
pub const SELECTOR: u8 = 3;
pub const PIN: u8 = 4;
pub const POWER: u8 = 5;
pub const VOLUME_KNOB: u8 = 6;
pub const BEEP: u8 = 7;

/// More connections than this are cut off (the spec allows 127; real codecs have up to a dozen or so).
const MAX_CONNECTIONS: usize = 32;

// parameters (verb F00)
const P_VENDOR: u32 = 0x00;
const P_NODES: u32 = 0x04;
const P_GROUP: u32 = 0x05;
const P_WIDGET: u32 = 0x09;
const P_PIN: u32 = 0x0C;
const P_AMP_IN: u32 = 0x0D;
const P_CONN_LEN: u32 = 0x0E;
const P_AMP_OUT: u32 = 0x12;

#[derive(Clone, Default)]
pub struct Widget {
    pub nid: u8,
    pub caps: u32,
    /// Pin capabilities and default configuration (pins only).
    pub pin_caps: u32,
    pub config: u32,
    /// Amplifier capabilities (the group's, where the widget has none of its own).
    pub amp_in: u32,
    pub amp_out: u32,
    pub connections: Vec<u8>,
}

impl Widget {
    pub fn kind(&self) -> u8 {
        (self.caps >> 20 & 0xF) as u8
    }
    pub fn has_amp_in(&self) -> bool {
        self.caps & 2 != 0
    }
    pub fn has_amp_out(&self) -> bool {
        self.caps & 4 != 0
    }
    pub fn has_power_control(&self) -> bool {
        self.caps & 1 << 10 != 0
    }
    pub fn digital(&self) -> bool {
        self.caps & 1 << 9 != 0
    }
    pub fn unsolicited(&self) -> bool {
        self.caps & 1 << 7 != 0
    }
    /// Pin: can it play, record, sense a plug, switch an external amplifier (EAPD)?
    pub fn can_output(&self) -> bool {
        self.pin_caps & 1 << 4 != 0
    }
    pub fn can_input(&self) -> bool {
        self.pin_caps & 1 << 5 != 0
    }
    pub fn presence_detect(&self) -> bool {
        self.pin_caps & 1 << 2 != 0
    }
    pub fn eapd(&self) -> bool {
        self.pin_caps & 1 << 16 != 0
    }
    pub fn headphone_amp(&self) -> bool {
        self.pin_caps & 1 << 3 != 0
    }
    /// Pin: 0 jack, 1 nothing connected, 2 built in, 3 both.
    pub fn connectivity(&self) -> u8 {
        (self.config >> 30) as u8
    }
    /// Pin: the default device (0 line out, 1 speaker, 2 headphone, 8 line in, 0xA microphone, ...).
    pub fn device(&self) -> u8 {
        (self.config >> 20 & 0xF) as u8
    }
}

/// The name of a pin's default device.
pub fn device_name(device: u8) -> &'static str {
    match device {
        0 => "line-out",
        1 => "speaker",
        2 => "headphone",
        3 => "cd",
        4 => "spdif-out",
        5 => "digital-out",
        8 => "line-in",
        9 => "aux",
        0xA => "mic",
        0xC => "spdif-in",
        0xD => "digital-in",
        _ => "other",
    }
}

pub struct Graph {
    /// Codec address on the link (0..15).
    pub addr: u32,
    /// Vendor and device id (vendor in the upper 16 bits).
    pub id: u32,
    /// The audio function group's node.
    pub group: u8,
    pub widgets: Vec<Widget>,
}

impl Graph {
    pub fn get(&self, nid: u8) -> Option<&Widget> {
        self.widgets.iter().find(|w| w.nid == nid)
    }

    pub fn count(&self, kind: u8) -> usize {
        self.widgets.iter().filter(|w| w.kind() == kind).count()
    }

    /// One line for `sound`.
    pub fn summary(&self) -> alloc::string::String {
        alloc::format!(
            "codec {}: {:04x}:{:04x}{}, {} widgets: {} DAC, {} ADC, {} mixer, {} selector, {} pin",
            self.addr,
            self.id >> 16,
            self.id & 0xFFFF,
            super::quirks::name(self.id).map(|n| alloc::format!(" ({n})")).unwrap_or_default(),
            self.widgets.len(),
            self.count(OUTPUT),
            self.count(INPUT),
            self.count(MIXER),
            self.count(SELECTOR),
            self.count(PIN),
        )
    }
}

impl Hda {
    /// Reads a widget's connection list (short or long form, with ranges), keeping only nodes in `nodes`.
    fn connections(&self, addr: u32, nid: u8, nodes: core::ops::Range<u16>) -> Vec<u8> {
        let length = self.parameter_at(addr, nid, P_CONN_LEN);
        let (count, long) = ((length & 0x7F) as usize, length & 0x80 != 0);
        let (per, bits) = if long { (2, 16) } else { (4, 8) };
        let mut out: Vec<u8> = Vec::new();
        let mut previous: Option<u16> = None;
        let mut i = 0;
        while i < count && out.len() < MAX_CONNECTIONS {
            let word = self.verb_at(addr, nid, 0xF02, i as u32);
            for k in 0..per {
                if i + k >= count || out.len() >= MAX_CONNECTIONS {
                    break;
                }
                let entry = (word >> (k * bits)) & ((1 << bits) - 1);
                let range = entry >> (bits - 1) & 1 != 0;
                let value = (entry & ((1 << (bits - 1)) - 1)) as u16;
                // a node outside the group stays as 0 (no widget), so that the positions still match the
                // codec's input numbers (amplifier index, selection)
                let valid = |n: u16| if nodes.contains(&n) { n as u8 } else { 0 };
                match (range, previous) {
                    // a range: every node after the previous entry up to this one
                    (true, Some(from)) if value > from => {
                        for n in from + 1..=value.min(from + MAX_CONNECTIONS as u16) {
                            if out.len() < MAX_CONNECTIONS {
                                out.push(valid(n));
                            }
                        }
                    }
                    (true, _) => out.push(0), // a range without a start
                    (false, _) => out.push(valid(value)),
                }
                previous = Some(value);
            }
            i += per;
        }
        out
    }

    /// Reads the audio function group of the codec at `addr`, if it has one.
    pub(super) fn read_graph(&self, addr: u32) -> Option<Graph> {
        let id = self.parameter_at(addr, 0, P_VENDOR);
        if id == 0 || id == u32::MAX {
            return None;
        }
        let root = self.parameter_at(addr, 0, P_NODES);
        let (first, count) = ((root >> 16 & 0xFF) as u16, (root & 0xFF) as u16);
        let group =
            (first..(first + count).min(256)).find(|&n| self.parameter_at(addr, n as u8, P_GROUP) & 0xFF == 1)? as u8;
        self.verb_at(addr, group, 0x705, 0); // the group to D0
        let (amp_in, amp_out) = (self.parameter_at(addr, group, P_AMP_IN), self.parameter_at(addr, group, P_AMP_OUT));
        let nodes = self.parameter_at(addr, group, P_NODES);
        let (first, count) = ((nodes >> 16 & 0xFF) as u16, (nodes & 0xFF) as u16);
        let range = first..(first + count).min(256);
        let mut widgets = Vec::with_capacity(count as usize);
        for n in range.clone() {
            let nid = n as u8;
            let caps = self.parameter_at(addr, nid, P_WIDGET);
            let mut w = Widget { nid, caps, ..Widget::default() };
            if w.has_amp_in() {
                w.amp_in = match self.parameter_at(addr, nid, P_AMP_IN) {
                    0 => amp_in,
                    a => a,
                };
            }
            if w.has_amp_out() {
                w.amp_out = match self.parameter_at(addr, nid, P_AMP_OUT) {
                    0 => amp_out,
                    a => a,
                };
            }
            if w.kind() == PIN {
                w.pin_caps = self.parameter_at(addr, nid, P_PIN);
                w.config = self.verb_at(addr, nid, 0xF1C, 0);
            }
            if caps & 1 << 8 != 0 {
                w.connections = self.connections(addr, nid, range.clone());
            }
            widgets.push(w);
        }
        let mut graph = Graph { addr, id, group, widgets };
        super::quirks::apply(&mut graph);
        Some(graph)
    }
}
