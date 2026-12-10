//! The `screen:` step of `derptool drive`: a screenshot that must have a given size and show a given color.
//! `screen:<name>:<width>x<height>:<RRGGBB>` fails unless the picture is that large and at least one pixel in a
//! hundred has that color (the desktop's background, for example). `screen:<name>:<W>x<H>:<RRGGBB>:<min>` wants
//! at least `min` such pixels instead (0: only count them, for text colors that must be absent). It prints what it
//! found: `screen <name>: <W>x<H>, <count> pixels of <RRGGBB>`.

use crate::driver::Vm;

pub fn step(vm: &mut Vm, value: &str) -> Result<(), String> {
    let usage = || format!("bad step screen:{value} (screen:<name>:<W>x<H>:<RRGGBB>[:<min pixels>])");
    let parts: Vec<&str> = value.split(':').collect();
    let (name, size, color, min) = match parts.as_slice() {
        [name, size, color] => (*name, *size, *color, None),
        [name, size, color, min] => (*name, *size, *color, Some(min.parse::<usize>().map_err(|_| usage())?)),
        _ => return Err(usage()),
    };
    let wanted = size.split_once('x').and_then(|(w, h)| Some((w.parse::<usize>().ok()?, h.parse::<usize>().ok()?)));
    let rgb = u32::from_str_radix(color, 16).ok().filter(|_| color.len() == 6);
    let (Some(wanted), Some(rgb)) = (wanted, rgb) else {
        return Err(usage());
    };
    let (w, h, _, pixels) = vm.screenshot_rgb(name)?;
    let target = [(rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8];
    let matching = pixels.chunks_exact(3).filter(|p| *p == target).count();
    println!("screen {name}: {w}x{h}, {matching} pixels of {color}");
    if (w, h) != wanted {
        return Err(format!("screen {name}: {w}x{h}, not {}x{}", wanted.0, wanted.1));
    }
    if matching < min.unwrap_or(w * h / 100) {
        return Err(format!("screen {name}: too few pixels of {color} ({matching})"));
    }
    Ok(())
}
