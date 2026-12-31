//! The screen as a whole: the firmware's framebuffer, or a display device that DerpOS drives itself. On the standard
//! VGA card of QEMU (`bochs`) another size only needs its registers set. The virtio-gpu does more: with it the
//! framebuffer is ordinary RAM, whoever writes to it reports the rows (`damage`), and the desktop's render thread
//! reports each frame's changed rectangle (`flush`); only those reach the host. The size can then change at any time
//! (`set_mode`). Without a device, or after an error of the virtio-gpu, the firmware's framebuffer is used as before
//! and nothing here costs more than a load or two.
//!
//! With Linux drivers in the kernel the virtio-gpu can be handed to Linux's (`display linux`, `linux`): the same
//! framebuffer, damage and flushes, on a DRM dumb buffer. The native driver is the default.

mod bochs;
pub mod linux;
pub mod trial;

use crate::sync::Mutex;
use crate::virtio::gpu::{self, Gpu, Picture};
use crate::{console, cpu, pci, println, screen, task};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

struct Device {
    gpu: Gpu,
    picture: Picture,
    /// Pictures no longer shown, with the tick they were replaced at: a render thread of the old size may still
    /// write to them for a moment.
    retired: Vec<(Picture, u64)>,
}

/// Who drives the display device.
enum Driver {
    Native(Device),
    /// Linux's virtio-gpu, with the picture it shows.
    Linux(linux::Picture),
}

static DEVICE: Mutex<Option<Driver>> = Mutex::new(None);
static ACTIVE: AtomicBool = AtomicBool::new(false);
/// Rows written since the last flush: the first in the high half, one past the last in the low half.
static DAMAGE: AtomicU64 = AtomicU64::new(EMPTY);
const EMPTY: u64 = (u32::MAX as u64) << 32;
const FLUSHER: usize = usize::MAX / 4;
/// The render thread's frames that changed something, summed up: their count, the time to write them and the
/// device's time in TSC ticks, and the pixels written.
static FRAMES: AtomicU64 = AtomicU64::new(0);
static COPY: AtomicU64 = AtomicU64::new(0);
static SEND: AtomicU64 = AtomicU64::new(0);
static PIXELS: AtomicU64 = AtomicU64::new(0);
/// Common sizes offered besides the one the host prefers.
const SIZES: [(u32, u32); 14] = [
    (640, 480),
    (800, 600),
    (1024, 768),
    (1280, 720),
    (1280, 800),
    (1280, 1024),
    (1366, 768),
    (1440, 900),
    (1600, 900),
    (1680, 1050),
    (1920, 1080),
    (1920, 1200),
    (2560, 1440),
    (3840, 2160),
];

/// Whether the size can change now.
pub fn active() -> bool {
    ACTIVE.load(Ordering::Relaxed) || bochs::active()
}

/// What drives the screen, for `display` and the settings.
pub fn driver() -> &'static str {
    if linux::active() {
        "virtio-gpu (Linux)"
    } else if ACTIVE.load(Ordering::Relaxed) {
        "virtio-gpu"
    } else if bochs::active() {
        "standard VGA"
    } else {
        "firmware framebuffer"
    }
}

/// Looks for a display device and moves the screen to it, at the size the firmware used (or the host's choice
/// when the firmware had no framebuffer). Call once the scheduler runs.
pub fn init() {
    let Some(f) = virtio_gpu() else {
        if bochs::init() {
            start_flusher(); // for the sizes on trial
        }
        return;
    };
    let Some(mut gpu) = Gpu::start(f) else {
        println!("display: the virtio-gpu did not start; the firmware framebuffer stays");
        return;
    };
    let size = console::framebuffer().map(|f| (f.1 as u32, f.2 as u32)).filter(|s| gpu::usable(s.0, s.1));
    let (width, height) = size.unwrap_or(gpu.preferred);
    let Some(picture) = gpu.show_new(width, height) else {
        gpu.stop();
        println!("display: the virtio-gpu did not take a picture; the firmware framebuffer stays");
        return;
    };
    let fb = picture.memory.ptr() as *mut u32;
    *DEVICE.lock() = Some(Driver::Native(Device { gpu, picture, retired: Vec::new() }));
    ACTIVE.store(true, Ordering::Release);
    console::use_framebuffer(fb, width as usize, height as usize, width as usize, true);
    screen::resized();
    start_flusher();
    println!("display: virtio-gpu {width}x{height}");
}

fn virtio_gpu() -> Option<pci::Function> {
    let mut found = None;
    pci::for_each(|f| {
        if found.is_none() && Gpu::matches(f) {
            found = Some(f);
        }
    });
    found
}

fn start_flusher() {
    static STARTED: AtomicBool = AtomicBool::new(false);
    if !STARTED.swap(true, Ordering::AcqRel) {
        task::spawn(flusher);
    }
}

/// Rows `top..bottom` of the screen were written (by anything but the render thread).
pub fn damage(top: usize, bottom: usize) {
    if !ACTIVE.load(Ordering::Relaxed) || top >= bottom {
        return;
    }
    let (top, bottom) = (top.min(u32::MAX as usize) as u64, bottom.min(u32::MAX as usize) as u64);
    let _ = DAMAGE.try_update(Ordering::AcqRel, Ordering::Relaxed, |now| {
        let (t, b) = (now >> 32, now & 0xFFFF_FFFF);
        Some(t.min(top) << 32 | b.max(bottom))
    });
}

/// All of the screen was written.
pub fn damage_all() {
    damage(0, u32::MAX as usize);
}

/// Sends the written rows every tick.
fn flusher() {
    loop {
        task::wait(FLUSHER, 1);
        trial::expire(); // here, so that a size on trial also goes back when the desktop was left
        let rows = DAMAGE.swap(EMPTY, Ordering::AcqRel);
        let (text_top, text_bottom) = console::take_dirty();
        let top = (rows >> 32).min(text_top.min(u32::MAX as usize) as u64) as u32;
        let bottom = (rows & 0xFFFF_FFFF).max(text_bottom.min(u32::MAX as usize) as u64) as u32;
        if top < bottom {
            send(None, 0, top, u32::MAX, bottom - top);
        }
    }
}

/// The render thread wrote a rectangle of the screen at `fb` (the frame took `copy` TSC ticks to write).
pub fn flush(fb: *const u32, x: usize, y: usize, width: usize, height: usize, copy: u64, pixels: usize) {
    if pixels == 0 {
        return;
    }
    FRAMES.fetch_add(1, Ordering::Relaxed);
    COPY.fetch_add(copy, Ordering::Relaxed);
    PIXELS.fetch_add(pixels as u64, Ordering::Relaxed);
    if !ACTIVE.load(Ordering::Relaxed) || width == 0 || height == 0 {
        return;
    }
    let start = cpu::rdtsc();
    send(Some(fb), x as u32, y as u32, width as u32, height as u32);
    SEND.fetch_add(cpu::rdtsc() - start, Ordering::Relaxed);
}

fn send(fb: Option<*const u32>, x: u32, y: u32, width: u32, height: u32) {
    let mut device = DEVICE.lock();
    let sent = match device.as_mut() {
        None => return,
        // a frame of the size before is not sent
        Some(Driver::Native(d)) if fb.is_some_and(|fb| fb as usize != d.picture.memory.ptr() as usize) => return,
        Some(Driver::Linux(picture)) if fb.is_some_and(|fb| fb as u64 != picture.pixels) => return,
        Some(Driver::Native(d)) => d.gpu.update(&d.picture, x, y, width, height).is_some(),
        Some(Driver::Linux(_)) => linux::flush(x, y, width, height),
    };
    if !sent {
        give_up(&mut device);
    }
}

/// After an error of the device: back to the firmware's framebuffer, if there is one. The device's pictures stay
/// allocated (the host may still read them).
fn give_up(device: &mut Option<Driver>) {
    ACTIVE.store(false, Ordering::Release);
    match device.take() {
        Some(Driver::Native(d)) => {
            d.gpu.stop();
            core::mem::forget(d);
        }
        // Linux's driver stays loaded, but the device no longer shows its picture
        Some(Driver::Linux(_)) => linux::abandon(),
        None => {}
    }
    console::use_firmware_framebuffer();
    screen::resized();
    println!("display: the virtio-gpu failed; back to the firmware framebuffer");
}

/// The sizes `set_mode` takes (empty without a device).
pub fn modes() -> Vec<(u32, u32)> {
    if bochs::active() {
        let now = console::framebuffer().map(|f| (f.1 as u32, f.2 as u32));
        let mut list = bochs::modes(SIZES.iter().copied());
        list.extend(now.filter(|s| !list.contains(s)));
        list.sort_unstable();
        return list;
    }
    let offered = match DEVICE.lock().as_ref() {
        Some(Driver::Native(d)) => alloc::vec![d.gpu.preferred],
        Some(Driver::Linux(_)) => linux::modes(),
        None => return Vec::new(),
    };
    let mut list: Vec<(u32, u32)> = SIZES.iter().copied().chain(offered).filter(|&(w, h)| gpu::usable(w, h)).collect();
    list.sort_unstable();
    list.dedup();
    list
}

/// The screens of the display device as the host reported them at the start: (width, height, on, the one the
/// picture is made for). Empty without a device. The others that are on mirror the picture.
pub fn monitors() -> Vec<(u32, u32, bool, bool)> {
    let device = DEVICE.lock();
    let d = match device.as_ref() {
        Some(Driver::Native(d)) => d,
        Some(Driver::Linux(_)) => return linux::monitors(),
        None => return Vec::new(),
    };
    let primary = d.gpu.primary() as usize;
    d.gpu.monitors[..d.gpu.monitor_count]
        .iter()
        .enumerate()
        .map(|(n, m)| (m.width, m.height, m.enabled, n == primary))
        .collect()
}

/// Shows the screen at another size now. Only with a display device.
pub fn set_mode(width: u32, height: u32) -> Result<(), &'static str> {
    if !gpu::usable(width, height) {
        return Err("the size must lie between 640x480 and 7680x4320");
    }
    if bochs::active() {
        return bochs::set_mode(width, height);
    }
    let mut device = DEVICE.lock();
    let d = match device.as_mut() {
        Some(Driver::Native(d)) => d,
        Some(Driver::Linux(picture)) => {
            linux::set_mode(picture, width, height)?;
            drop(device);
            damage_all();
            return Ok(());
        }
        None => return Err("only a display device (virtio-gpu, standard VGA) can change the mode now"),
    };
    if (d.picture.width, d.picture.height) == (width, height) {
        return Ok(());
    }
    let now = cpu::ticks();
    // pictures replaced more than two seconds ago are no longer written by anyone
    let mut kept = Vec::new();
    for (picture, since) in core::mem::take(&mut d.retired) {
        if now - since > 2 * cpu::TIMER_HZ { drop(picture) } else { kept.push((picture, since)) }
    }
    d.retired = kept;
    let Some(picture) = d.gpu.show_new(width, height) else {
        // the old picture may no longer be shown either: show it again, or give up on the device
        let (old_width, old_height) = (d.picture.width, d.picture.height);
        let shown = d.gpu.update(&d.picture, 0, 0, old_width, old_height);
        if shown.is_none() {
            give_up(&mut device);
        }
        return Err("the device did not take the new size");
    };
    let old = core::mem::replace(&mut d.picture, picture);
    if d.gpu.release(&old).is_none() {
        give_up(&mut device);
        return Err("the device failed");
    }
    d.retired.push((old, now));
    let fb = d.picture.memory.ptr() as *mut u32;
    drop(device);
    console::use_framebuffer(fb, width as usize, height as usize, width as usize, true);
    screen::resized();
    damage_all();
    Ok(())
}

/// The render thread's frames that changed something: (their count, and on average: microseconds to write one,
/// microseconds the device took, pixels written).
pub fn frame_cost() -> (u64, u64, u64, u64) {
    let frames = FRAMES.load(Ordering::Relaxed);
    let average = |sum: u64| sum / frames.max(1);
    let us = |ticks: u64| (ticks as u128 * 1_000_000 / cpu::tsc_per_second().max(1) as u128) as u64;
    let (copy, send) = (COPY.load(Ordering::Relaxed), SEND.load(Ordering::Relaxed));
    (frames, us(average(copy)), us(average(send)), average(PIXELS.load(Ordering::Relaxed)))
}

/// After a panic: shows what was written, if the device is free (other CPUs are stopped).
pub fn panic_flush() {
    if !ACTIVE.load(Ordering::Relaxed) {
        return;
    }
    if linux::active() {
        linux::panic_reset();
        return;
    }
    if let Some(mut device) = DEVICE.try_lock() {
        if let Some(Driver::Native(d)) = device.as_mut() {
            let (width, height) = (d.picture.width, d.picture.height);
            let _ = d.gpu.update(&d.picture, 0, 0, width, height);
        }
        core::mem::forget(device); // nothing runs after a panic; the release would wake threads
    }
}
