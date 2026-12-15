//! Paths through the widget graph: from each connected output pin (line out, speaker, headphone) back to a DAC, and
//! from an ADC to an input pin (microphone, line in). The search is depth first with a visited set and a depth limit
//! (graphs may have cycles through mixers). Setting a path up powers its widgets, selects the right input of
//! selectors and pins, unmutes the amplifiers at 0 dB (never above), switches the pin on and turns on EAPD.

use super::Hda;
use super::codec::{self, Graph, Widget};
use alloc::vec::Vec;

/// At most this many widgets between a pin and its converter.
const MAX_DEPTH: usize = 8;

/// A path: `nodes[0]` is the pin, the last one the converter.
#[derive(Clone, Debug, PartialEq)]
pub struct Path {
    pub nodes: Vec<u8>,
    pub device: u8,
    pub built_in: bool,
}

impl Path {
    pub fn pin(&self) -> u8 {
        self.nodes[0]
    }
    pub fn converter(&self) -> u8 {
        *self.nodes.last().unwrap_or(&0)
    }
}

/// From `from`, follows the connection lists to a widget of type `goal`.
fn search(graph: &Graph, from: u8, goal: u8, path: &mut Vec<u8>, seen: &mut Vec<u8>) -> bool {
    if path.len() > MAX_DEPTH || seen.contains(&from) {
        return false;
    }
    let Some(w) = graph.get(from) else { return false };
    seen.push(from);
    path.push(from);
    if w.kind() == goal && path.len() > 1 {
        return true;
    }
    // only through widgets that pass sound on
    if path.len() == 1 || matches!(w.kind(), codec::MIXER | codec::SELECTOR) {
        for &next in &w.connections {
            if search(graph, next, goal, path, seen) {
                return true;
            }
        }
    }
    path.pop();
    false
}

fn usable(w: &Widget) -> bool {
    w.kind() == codec::PIN && w.connectivity() != 1 && !w.digital()
}

/// Every output pin that is connected, with the path to its DAC. Built-in speakers and jacks alike.
pub fn outputs(graph: &Graph) -> Vec<Path> {
    let mut found = Vec::new();
    for w in graph.widgets.iter().filter(|w| usable(w) && w.can_output() && matches!(w.device(), 0 | 1 | 2 | 0xF)) {
        let (mut path, mut seen) = (Vec::new(), Vec::new());
        if search(graph, w.nid, codec::OUTPUT, &mut path, &mut seen) {
            found.push(Path { nodes: path, device: w.device(), built_in: w.connectivity() == 2 });
        }
    }
    found
}

/// Every input pin (microphone, line in, aux) that an ADC can reach; microphones first, jacks before built-in ones.
pub fn inputs(graph: &Graph) -> Vec<Path> {
    let mut found: Vec<Path> = Vec::new();
    for adc in graph.widgets.iter().filter(|w| w.kind() == codec::INPUT && !w.digital()) {
        for pin in graph.widgets.iter().filter(|w| usable(w) && w.can_input() && matches!(w.device(), 8 | 9 | 0xA)) {
            if found.iter().any(|p| p.pin() == pin.nid) {
                continue;
            }
            // search from the ADC towards the pin: the connection lists point upstream
            let (mut path, mut seen) = (Vec::new(), Vec::new());
            if reach(graph, adc.nid, pin.nid, &mut path, &mut seen) {
                path.reverse();
                found.push(Path { nodes: path, device: pin.device(), built_in: pin.connectivity() == 2 });
            }
        }
    }
    found.sort_by_key(|p| (p.device != 0xA, p.built_in));
    found
}

fn reach(graph: &Graph, from: u8, pin: u8, path: &mut Vec<u8>, seen: &mut Vec<u8>) -> bool {
    if path.len() > MAX_DEPTH || seen.contains(&from) {
        return false;
    }
    let Some(w) = graph.get(from) else { return false };
    seen.push(from);
    path.push(from);
    if from == pin {
        return true;
    }
    if path.len() == 1 || matches!(w.kind(), codec::MIXER | codec::SELECTOR) {
        for &next in &w.connections {
            if reach(graph, next, pin, path, seen) {
                return true;
            }
        }
    }
    path.pop();
    false
}

impl Hda {
    /// Gain step of 0 dB (the offset), never more than the amplifier has.
    fn zero_db(caps: u32) -> u32 {
        (caps & 0x7F).min(caps >> 8 & 0x7F)
    }

    fn power(&self, graph: &Graph, w: &Widget) {
        if w.has_power_control() {
            self.verb_at(graph.addr, w.nid, 0x705, 0);
        }
    }

    /// Unmutes input `index` of a widget (the others of a mixer are muted, so nothing else leaks in).
    fn open_input(&self, graph: &Graph, w: &Widget, index: usize) {
        if !w.has_amp_in() {
            return;
        }
        let gain = Self::zero_db(w.amp_in);
        let inputs = if w.kind() == codec::MIXER { w.connections.len().max(1) } else { 1 };
        for i in 0..inputs.min(16) {
            let at = if w.kind() == codec::MIXER { i } else { index };
            let mute = if at == index { 0 } else { 0x80 };
            self.verb16_at(graph.addr, w.nid, 0x3, 0x7000 | (at as u32) << 8 | mute | gain);
        }
    }

    fn open_output(&self, graph: &Graph, w: &Widget) {
        if w.has_amp_out() {
            self.verb16_at(graph.addr, w.nid, 0x3, 0xB000 | Self::zero_db(w.amp_out));
        }
    }

    /// Powers and opens every widget of a path; `towards(i)` is the node at position i's input side.
    fn open_path(&self, graph: &Graph, path: &Path, output: bool) {
        for (i, &nid) in path.nodes.iter().enumerate() {
            let Some(w) = graph.get(nid) else { continue };
            self.power(graph, w);
            self.open_output(graph, w);
            // the next node upstream: towards the DAC for an output, towards the pin for an input
            let upstream =
                if output { path.nodes.get(i + 1) } else { i.checked_sub(1).and_then(|j| path.nodes.get(j)) };
            if let Some(&up) = upstream
                && let Some(index) = w.connections.iter().position(|&c| c == up)
            {
                if w.connections.len() > 1 && w.kind() != codec::MIXER {
                    self.verb_at(graph.addr, nid, 0x701, index as u32); // select it
                }
                self.open_input(graph, w, index);
            }
        }
    }

    /// Switches an output path on: the pin drives (headphones with their amplifier), EAPD on.
    pub(super) fn enable_output(&self, graph: &Graph, path: &Path) {
        self.open_path(graph, path, true);
        if let Some(pin) = graph.get(path.pin()) {
            self.set_pin_output(graph, pin, true);
            if pin.eapd() {
                self.verb_at(graph.addr, pin.nid, 0x70C, 2);
            }
        }
    }

    /// The pin control of an output pin: on (with the headphone amplifier for headphones) or off.
    pub(super) fn set_pin_output(&self, graph: &Graph, pin: &Widget, on: bool) {
        let hp = pin.device() == 2 && pin.headphone_amp();
        self.verb_at(
            graph.addr,
            pin.nid,
            0x707,
            if !on {
                0
            } else if hp {
                0xC0
            } else {
                0x40
            },
        );
    }

    /// Switches an input path on: the pin listens (a microphone gets its bias voltage), the ADC's input is selected.
    pub(super) fn enable_input(&self, graph: &Graph, path: &Path) {
        self.open_path(graph, path, false);
        if let Some(pin) = graph.get(path.pin()) {
            // VRef 80 % for a microphone, if the pin offers it
            let vref = if pin.device() == 0xA && pin.pin_caps & 1 << 12 != 0 { 4 } else { 0 };
            self.verb_at(graph.addr, pin.nid, 0x707, 0x20 | vref);
            if pin.has_amp_in() {
                self.verb16_at(graph.addr, pin.nid, 0x3, 0x7000 | Self::zero_db(pin.amp_in));
            }
        }
    }
}

/// Path search on a made-up graph with a mixer, a selector, a cycle and a node that does not exist.
pub fn selftest() -> bool {
    let w = |nid: u8, kind: u32, connections: &[u8]| Widget {
        nid,
        caps: kind << 20 | 1 << 8,
        connections: connections.to_vec(),
        ..Widget::default()
    };
    let pin = |nid: u8, device: u32, connectivity: u32, connections: &[u8], caps: u32| Widget {
        pin_caps: caps,
        config: connectivity << 30 | device << 20,
        ..w(nid, 4, connections)
    };
    let graph = Graph {
        addr: 0,
        id: 0,
        group: 1,
        widgets: alloc::vec![
            w(2, 0, &[]),                // DAC
            w(3, 1, &[7, 9]),            // ADC <- selector 7, or a missing node
            w(5, 2, &[2, 6, 5, 99]),     // mixer <- DAC, line in, itself, a node that does not exist
            w(7, 3, &[8, 6]),            // selector <- mic, line in
            pin(10, 0, 0, &[5], 1 << 4), // line out jack <- mixer
            pin(11, 1, 2, &[5], 1 << 4), // built-in speaker <- mixer
            pin(12, 2, 1, &[5], 1 << 4), // headphone, nothing connected
            pin(8, 0xA, 0, &[], 1 << 5), // mic jack
            pin(6, 8, 0, &[], 1 << 5),   // line in jack
        ],
    };
    let out = outputs(&graph);
    let ins = inputs(&graph);
    out.len() == 2
        && out[0].nodes == [10, 5, 2]
        && out[1].nodes == [11, 5, 2]
        && out[1].built_in
        && ins.len() == 2
        && ins[0].nodes == [8, 7, 3]
        && ins[0].device == 0xA
        && ins[1].nodes == [6, 7, 3]
}
