//! `display`: what drives the screen, its size, the cost of the desktop's last frame; `display modes` and
//! `display mode <width>x<height>` with a display device (virtio-gpu), which changes the size at once.

use crate::{console, display, println, script};

pub fn display(args: &str) {
    let words = crate::pipe::words(args);
    match words.iter().map(|w| w.as_str()).collect::<alloc::vec::Vec<_>>().as_slice() {
        [] => {
            let size = console::framebuffer()
                .map_or(alloc::string::String::from("none"), |f| alloc::format!("{}x{}", f.1, f.2));
            println!("display: {} {size}", display::driver());
            let (frames, copy, send, pixels) = display::frame_cost();
            if frames > 0 {
                println!(
                    "desktop frames: {frames}, on average {pixels} pixels changed, written in {copy} us, sent in {send} us"
                );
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
                Ok(()) => println!("display: virtio-gpu {size}"),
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
