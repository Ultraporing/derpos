//! `streamtone [hertz] [milliseconds]`: plays a tone through the continuous audio stream (a test of `hda::stream_*`).

use crate::{hda, println, script};

pub fn streamtone(args: &str) {
    let mut numbers = args.split_whitespace().map(|w| w.parse::<u32>());
    let (hz, ms) = (numbers.next().unwrap_or(Ok(440)), numbers.next().unwrap_or(Ok(300)));
    let (Ok(hz), Ok(ms)) = (hz, ms) else {
        println!("usage: streamtone [hertz 20-20000] [milliseconds 1-5000]");
        script::fail();
        return;
    };
    if !(20..=20_000).contains(&hz) || !(1..=5000).contains(&ms) {
        println!("usage: streamtone [hertz 20-20000] [milliseconds 1-5000]");
        script::fail();
        return;
    }
    if let Err(e) = hda::stream_start() {
        println!("streamtone: {e}");
        script::fail();
        return;
    }
    let samples = hda::tone(hz, ms, 9000);
    let mut at = 0;
    let deadline = crate::cpu::Deadline::after_ms(ms as u64 + 2000);
    while at < samples.len() && !deadline.expired() {
        let taken = hda::stream_push(&samples[at..]);
        at += taken * 2;
        hda::stream_wait(2);
    }
    // let the last frames play; pushing nothing still clears what has been played
    for _ in 0..4 {
        hda::stream_push(&[]);
        hda::stream_wait(2);
    }
    hda::stream_stop();
}
