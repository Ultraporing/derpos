//! Bringing the controller up: reset, find the codecs, read their graphs, switch the output paths and the chosen
//! input path on and give the converters their stream tags (1 for playing, 2 for recording).

use super::*;
use alloc::format;

/// Stream tags: the DACs listen to 1, the ADC sends on 2.
pub(super) const OUT_TAG: u32 = 1;
pub(super) const IN_TAG: u32 = 2;

impl Hda {
    pub(super) fn start(base: usize) -> Option<Hda> {
        let mut hda = Hda {
            ring: None,
            base,
            output_stream: 0,
            input_stream: None,
            graphs: Vec::new(),
            outputs: Vec::new(),
            input: None,
            jacks: jack::Jacks::default(),
            description: String::new(),
            silent: core::sync::atomic::AtomicU32::new(0),
        };
        let wait = |hda: &Hda, set: bool| {
            let end = cpu::Deadline::after_ms(100);
            while (hda.r32(GCTL) & 1 != 0) != set {
                if end.expired() {
                    return false;
                }
            }
            true
        };
        hda.w32(GCTL, 0);
        if !wait(&hda, false) {
            return None;
        }
        hda.w32(GCTL, 1);
        if !wait(&hda, true) {
            return None;
        }
        // the codecs announce themselves some time after the reset
        let end = cpu::Deadline::after_ms(200);
        while hda.r16(STATESTS) & 0x7FFF == 0 && !end.expired() {}
        let present = hda.r16(STATESTS) & 0x7FFF;
        if present == 0 {
            return None;
        }
        let inputs = (hda.r16(GCAP) >> 8 & 0xF) as usize;
        let outputs = (hda.r16(GCAP) >> 12 & 0xF) as usize;
        if outputs == 0 {
            return None;
        }
        hda.output_stream = 0x80 + 0x20 * inputs;
        hda.input_stream = (inputs > 0).then_some(0x80);

        for addr in (0..15).filter(|a| present & 1 << a != 0) {
            if let Some(graph) = hda.read_graph(addr) {
                hda.graphs.push(graph);
            }
        }
        // every output path of every codec plays the one stream
        for (g, graph) in hda.graphs.iter().enumerate() {
            for path in paths::outputs(graph) {
                hda.outputs.push((g, path));
            }
        }
        if hda.outputs.is_empty() {
            return None;
        }
        // recording: the first input (microphones first) of the first codec that has one
        hda.input =
            hda.graphs.iter().enumerate().find_map(|(g, graph)| paths::inputs(graph).first().map(|p| (g, p.clone())));
        for (g, path) in &hda.outputs {
            let graph = &hda.graphs[*g];
            hda.enable_output(graph, path);
            hda.verb_at(graph.addr, path.converter(), 0x706, OUT_TAG << 4); // stream tag 1, channel 0
        }
        if let Some((g, path)) = &hda.input
            && hda.input_stream.is_some()
        {
            let graph = &hda.graphs[*g];
            hda.enable_input(graph, path);
            hda.verb_at(graph.addr, path.converter(), 0x706, IN_TAG << 4);
        }
        for graph in &hda.graphs {
            hda.apply_late(graph);
        }
        hda.set_output_format();
        hda.jacks = jack::Jacks::find(&hda.graphs, &hda.outputs);
        hda.describe();
        Some(hda)
    }

    fn describe(&mut self) {
        let mut text =
            format!("HDA codec {} with {} output(s)", self.graphs[self.outputs[0].0].addr, self.outputs.len());
        for (g, graph) in self.graphs.iter().enumerate() {
            text.push_str(&format!("\n  {}", graph.summary()));
            for (_, path) in self.outputs.iter().filter(|(i, _)| *i == g) {
                text.push_str(&format!("\n    out: {} {}", codec::device_name(path.device), route(path)));
            }
            for path in paths::inputs(graph) {
                let used = self.input.as_ref().is_some_and(|(i, p)| *i == g && *p == path);
                text.push_str(&format!(
                    "\n    in:  {} {}{}",
                    codec::device_name(path.device),
                    route(&path),
                    if used { " (recording source)" } else { "" }
                ));
            }
        }
        if self.input.is_none() || self.input_stream.is_none() {
            text.push_str("\n  no input to record from");
        }
        if self.jacks.watched() {
            text.push_str("\n  headphone jack watched: plugging in switches the speakers off");
        }
        self.description = text;
    }
}

/// "pin 3 <- 2" style: the nodes from the pin to the converter.
fn route(path: &paths::Path) -> String {
    let nodes: Vec<String> = path.nodes.iter().map(|n| format!("{n}")).collect();
    format!("(nodes {})", nodes.join(" - "))
}
