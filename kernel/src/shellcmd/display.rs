//! `display`: what drives the screen, its size, the cost of the desktop's last frame; `display modes` and
//! `display mode <width>x<height>` with a display device (virtio-gpu, standard VGA), which changes the size at once.
//! `display linux` hands the virtio-gpu to Linux's driver (kernels with Linux drivers), `display selftest` checks its
//! fences and page flips.

use crate::{console, display, println, script};

pub fn display(args: &str) {
    let words = crate::pipe::words(args);
    match words.iter().map(|w| w.as_str()).collect::<alloc::vec::Vec<_>>().as_slice() {
        [] => {
            let size = console::framebuffer()
                .map_or(alloc::string::String::from("none"), |f| alloc::format!("{}x{}", f.1, f.2));
            println!("display: {} {size}", display::driver());
            let monitors = display::monitors();
            if !monitors.is_empty() {
                let on = monitors.iter().filter(|m| m.2).count();
                let list: alloc::vec::Vec<_> = monitors
                    .iter()
                    .enumerate()
                    .map(|(n, m)| {
                        let state = if m.3 {
                            "main"
                        } else if m.2 {
                            "mirror"
                        } else {
                            "off"
                        };
                        alloc::format!("{}: {}x{} {state}", n + 1, m.0, m.1)
                    })
                    .collect();
                println!("monitors: {} ({on} on) {}", monitors.len(), list.join(", "));
            }
            if let Some(seconds) = display::trial::seconds_left() {
                println!("the size is on trial: back in {seconds} s unless kept in Settings > Display");
            }
            let (frames, copy, send, pixels) = display::frame_cost();
            if frames > 0 {
                println!(
                    "desktop frames: {frames}, on average {pixels} pixels changed, written in {copy} us, sent in {send} us"
                );
            }
        }
        ["linux"] => {
            if let Err(e) = display::linux::switch() {
                println!("display: {e}");
            }
        }
        ["selftest"] => {
            if !display::linux::selftest() {
                println!("display: the selftest is of Linux's driver (`display linux` first)");
            }
        }
        ["modes"] => {
            let modes = display::modes();
            if modes.is_empty() {
                println!(
                    "the firmware's framebuffer: the resolution is chosen in Settings and counts from the next start"
                );
            }
            for (width, height) in modes {
                println!("{width}x{height}");
            }
        }
        ["mode", size] => {
            let parsed = size.split_once('x').and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)));
            let result = match parsed {
                Some((width, height)) => display::set_mode(width, height),
                None => Err("usage: display mode <width>x<height>"),
            };
            match result {
                Ok(()) => println!("display: {} {size}", display::driver()),
                Err(e) => {
                    println!("display: {e}");
                    script::fail();
                }
            }
        }
        _ => {
            println!("usage: display [modes | mode <width>x<height>]");
            script::fail();
        }
    }
}
