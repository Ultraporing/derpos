//! `streamtone [hertz[,hertz...]] [milliseconds]`: plays tones through channels of the kernel mixer, all at the same
//! time: the first at 48 kHz, the others at 22.05 kHz (so the rate conversion is heard too). A test of the mixer.

use crate::hda::{Class, Stream};
use crate::{println, script};
use alloc::vec::Vec;

const USAGE: &str = "usage: streamtone [hertz 20-20000[,hertz...]] [milliseconds 1-5000]";

/// A sine-like tone at `rate` (the parabola of `hda::tone`, sampled at another rate).
fn tone_at(hz: u32, ms: u32, rate: u32) -> Vec<i16> {
    let frames = rate as usize * ms as usize / 1000;
    let mut out = Vec::with_capacity(frames * 2);
    for i in 0..frames {
        let phase = ((i as u64 * hz as u64 * 65536 / rate as u64) & 0xFFFF) as i64;
        let t = phase & 0x7FFF;
        let half = (t * (32768 - t)) >> 13;
        let value = (if phase < 32768 { half } else { -half }) * 9000 / 32768;
        out.push(value as i16);
        out.push(value as i16);
    }
    out
}

pub fn streamtone(args: &str) {
    let mut words = args.split_whitespace();
    let tones: Option<Vec<u32>> = words
        .next()
        .unwrap_or("440")
        .split(',')
        .map(|w| w.parse().ok().filter(|h| (20..=20_000).contains(h)))
        .collect();
    let ms = words.next().map_or(Some(300), |w| w.parse::<u32>().ok().filter(|m| (1..=5000).contains(m)));
    let (Some(tones), Some(ms)) = (tones, ms) else {
        println!("{USAGE}");
        script::fail();
        return;
    };
    if tones.is_empty() || tones.len() > 4 {
        println!("{USAGE}");
        script::fail();
        return;
    }
    let mut playing = Vec::new();
    for (n, &hz) in tones.iter().enumerate() {
        let rate = if n == 0 { 48_000 } else { 22_050 };
        match Stream::open(Class::Program, rate) {
            Ok(stream) => playing.push((stream, tone_at(hz, ms, rate), 0usize)),
            Err(e) => {
                println!("streamtone: {e}");
                script::fail();
                return;
            }
        }
    }
    let deadline = crate::cpu::Deadline::after_ms(ms as u64 + 2000);
    while playing.iter().any(|(_, s, at)| *at < s.len()) && !deadline.expired() {
        for (stream, samples, at) in playing.iter_mut() {
            if *at < samples.len() {
                *at += stream.push(&samples[*at..]) * 2;
            }
        }
        playing[0].0.wait(2);
    }
    // let the last frames play
    for (stream, _, _) in &playing {
        stream.drain();
    }
}
