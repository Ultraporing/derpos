//! The `screen:` step of `derptool drive`: a screenshot that must have a given size and show a given color.
//! `screen:<name>:<width>x<height>:<RRGGBB>` fails unless the picture is that large and at least one pixel in a
//! hundred has that color (the desktop's background, for example). It prints what it found.

use crate::driver::Vm;

pub fn step(vm: &mut Vm, value: &str) -> Result<(), String> {
    let parts: Vec<&str> = value.split(':').collect();
    let [name, size, color] = parts.as_slice() else {
        return Err(format!("bad step screen:{value} (screen:<name>:<W>x<H>:<RRGGBB>)"));
    };
    let wanted = size.split_once('x').and_then(|(w, h)| Some((w.parse::<usize>().ok()?, h.parse::<usize>().ok()?)));
    let rgb = u32::from_str_radix(color, 16).ok().filter(|_| color.len() == 6);
    let (Some(wanted), Some(rgb)) = (wanted, rgb) else {
        return Err(format!("bad step screen:{value} (screen:<name>:<W>x<H>:<RRGGBB>)"));
    };
    let (w, h, _, pixels) = vm.screenshot_rgb(name)?;
    let target = [(rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8];
    let matching = pixels.chunks_exact(3).filter(|p| *p == target).count();
    println!("screen {name}: {w}x{h}, {matching} pixels of {color}");
    if (w, h) != wanted {
        return Err(format!("screen {name}: {w}x{h}, not {}x{}", wanted.0, wanted.1));
    }
    if matching * 100 < w * h {
        return Err(format!("screen {name}: too few pixels of {color} ({matching})"));
    }
    Ok(())
}
