//! `volume`: the kernel mixer's volumes. `volume` shows them and the open channels, `volume <0-100>` sets the master
//! volume, `volume mute|unmute`, `volume <system|dos|programs> <0-100>` the volume of one class of sounds.

use crate::hda::{CLASS_NAMES, mixer};
use crate::{println, script};

const USAGE: &str = "usage: volume [0-100 | mute | unmute | system|dos|programs 0-100]";

fn percent(word: &str) -> Option<u32> {
    word.trim_end_matches('%').parse::<u32>().ok().filter(|p| *p <= 100)
}

pub fn volume(args: &str) {
    let words: alloc::vec::Vec<&str> = args.split_whitespace().collect();
    match words.as_slice() {
        [] => show(),
        ["mute"] => mixer::set_muted(true),
        ["unmute"] => mixer::set_muted(false),
        [p] if percent(p).is_some() => {
            mixer::set_master(percent(p).unwrap_or(100));
            mixer::set_muted(false);
        }
        [class, p] if percent(p).is_some() && CLASS_NAMES.contains(class) => {
            let index = CLASS_NAMES.iter().position(|c| c == class).unwrap_or(0);
            mixer::set_class_volume(index, percent(p).unwrap_or(100));
        }
        _ => {
            println!("{USAGE}");
            script::fail();
            return;
        }
    }
    if !words.is_empty() {
        println!("volume: master {}%{}", mixer::master(), if mixer::muted() { " (muted)" } else { "" });
    }
}

fn show() {
    println!("volume: master {}%{}", mixer::master(), if mixer::muted() { " (muted)" } else { "" });
    for (i, name) in CLASS_NAMES.iter().enumerate() {
        println!("  {name:<9} {}%", mixer::class_volume(i));
    }
    let open = crate::hda::channels();
    if open.is_empty() {
        println!("  no sound is playing");
    }
    for (slot, class, ms) in open {
        println!("  channel {slot}: {} ({ms} ms queued)", CLASS_NAMES[class as usize]);
    }
}
