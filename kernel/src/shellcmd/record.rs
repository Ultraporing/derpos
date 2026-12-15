//! `record <file.wav> [seconds]`: records from the microphone (or line in) into a WAV file, 48 kHz 16-bit stereo,
//! 5 seconds unless given (at most `hda::MAX_SECONDS`). Needs the Audio right (checked by the shell's dispatcher and
//! here again) and the file right; while it records, the console says so and the taskbar shows REC.

use crate::files::Files;
use crate::session::{Right, policy};
use crate::{hda, println, script};

const USAGE: &str = "usage: record <file.wav> [seconds 1-60]";

pub fn record(args: &str, files: &mut Files) {
    let words = crate::pipe::words(args);
    let seconds = match words.get(1).map(|w| w.parse::<u32>()) {
        None => Ok(5),
        Some(Ok(s)) if (1..=hda::MAX_SECONDS).contains(&s) => Ok(s),
        _ => Err(()),
    };
    let (Some(path), Ok(seconds), None) = (words.first(), seconds, words.get(2)) else {
        println!("{USAGE}");
        script::fail();
        return;
    };
    if !policy::refuse_unless(Right::Audio) || !policy::refuse_unless(Right::Files) {
        return;
    }
    let Some(source) = hda::record_source() else {
        println!("record: no microphone or line input");
        script::fail();
        return;
    };
    println!("record: RECORDING from {source} for {seconds} s");
    let result = hda::record(seconds);
    println!("record: recording stopped");
    match result {
        Ok(samples) => {
            let frames = samples.len() / 2;
            match files.write(path, &hda::wav_file(&samples, hda::mixer::RATE)) {
                Ok(()) => {
                    println!("record: {path}: {frames} frames ({}.{:03} s)", frames / 48_000, frames % 48_000 / 48)
                }
                Err(e) => {
                    println!("record: {path}: {e}");
                    script::fail();
                }
            }
        }
        Err(e) => {
            println!("record: {e}");
            script::fail();
        }
    }
}
