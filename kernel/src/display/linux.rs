//! The virtio-gpu under Linux's driver (#321, `lx::gpu`). Without the Linux drivers in the kernel there is only the
//! answer that they are not.

#[cfg(feature = "linux-drivers")]
pub use with::*;
#[cfg(not(feature = "linux-drivers"))]
pub use without::*;

#[cfg(feature = "linux-drivers")]
mod with {
    use crate::display::{ACTIVE, DEVICE, Driver, virtio_gpu};
    use crate::lx::gpu;
    pub use crate::lx::gpu::Picture;
    use crate::sync::Mutex;
    use crate::virtio::gpu as native;
    use crate::{console, println, screen};
    use alloc::string::String;
    use alloc::vec::Vec;
    use core::sync::atomic::{AtomicBool, Ordering};

    static SHOWN: AtomicBool = AtomicBool::new(false);
    /// One `display linux` at a time.
    static SWITCHING: Mutex<()> = Mutex::new(());

    pub fn active() -> bool {
        SHOWN.load(Ordering::Relaxed)
    }

    /// The screen is no longer Linux's.
    pub fn abandon() {
        SHOWN.store(false, Ordering::Release);
        panic_reset();
    }

    /// The console writes to the picture from now on.
    fn adopt(picture: Picture) {
        console::use_framebuffer(
            picture.pixels as *mut u32,
            picture.width as usize,
            picture.height as usize,
            picture.pitch as usize / 4,
            true,
        );
        screen::resized();
    }

    /// Hands the virtio-gpu to Linux's driver and shows the screen through it. The native driver stays where the
    /// drivers cannot be loaded and comes back if they do not work.
    pub fn switch() -> Result<(), String> {
        let _one = SWITCHING.lock();
        if active() {
            return Ok(());
        }
        // the virtio-gpu, else an AMD or Intel card, whose own driver DerpOS does not have: it shows the firmware's
        // picture. Of both, the one the firmware draws on.
        let device = virtio_gpu();
        let set = match device {
            Some(_) => gpu::Set::Virtio,
            None if has_card(0x1002) && (gpu::drawn_by() != Some(0x8086) || !has_card(0x8086)) => gpu::Set::Amd,
            None if has_card(0x8086) => gpu::Set::Intel,
            None => return Err(String::from("there is no virtio-gpu and no AMD or Intel card in this machine")),
        };
        let size = console::framebuffer().map(|f| (f.1 as u32, f.2 as u32)).unwrap_or((0, 0));
        let mut released = false;
        let shown = gpu::start(set, || {
            released = true;
            stop_native();
        })
        .and_then(|()| gpu::show(size.0, size.1).ok_or_else(|| String::from("no picture could be shown")));
        match shown {
            Ok(picture) => {
                *DEVICE.lock() = Some(Driver::Linux(picture));
                SHOWN.store(true, Ordering::Release);
                ACTIVE.store(true, Ordering::Release);
                adopt(picture);
                crate::display::start_flusher();
                crate::display::damage_all();
                let name = match set {
                    gpu::Set::Amd => "amdgpu",
                    gpu::Set::Intel => "i915/xe",
                    _ => "virtio-gpu",
                };
                println!("display: {name} (Linux) {}x{}", picture.width, picture.height);
                Ok(())
            }
            Err(e) => {
                if released && let Some(device) = device {
                    // whatever the drivers started must not go on using the device
                    native::reset(device);
                    crate::display::init();
                } else if released {
                    console::use_firmware_framebuffer();
                    screen::resized();
                    // no reset brings the card back to what the firmware set up
                    println!("display: the card did not come up. If the screen stays dark or garbled, restart");
                    println!("display: the machine (`reboot`, or the power button).");
                }
                Err(e)
            }
        }
    }

    /// A display controller (class 0x03) of this vendor?
    fn has_card(vendor: u32) -> bool {
        let mut found = false;
        crate::pci::for_each(|f| found |= f.read(0) & 0xFFFF == vendor && f.read(8) >> 24 == 3);
        found
    }

    fn stop_native() {
        let mut current = DEVICE.lock();
        ACTIVE.store(false, Ordering::Release);
        if let Some(Driver::Native(d)) = current.take() {
            d.gpu.stop();
            core::mem::forget(d); // a render thread may still write to the picture
            console::use_firmware_framebuffer();
            screen::resized();
        }
    }

    pub fn flush(x: u32, y: u32, width: u32, height: u32) -> bool {
        gpu::flush(x, y, width, height)
    }

    pub fn modes() -> Vec<(u32, u32)> {
        gpu::modes()
    }

    pub fn monitors() -> Vec<(u32, u32, bool, bool)> {
        let screens = gpu::screens();
        let primary = screens.iter().position(|s| s.2);
        screens.iter().enumerate().map(|(n, &(w, h, on))| (w, h, on, Some(n) == primary)).collect()
    }

    /// Another size; `current` is the picture shown until now.
    pub fn set_mode(current: &mut Picture, width: u32, height: u32) -> Result<(), &'static str> {
        if (current.width, current.height) != (width, height) {
            *current = gpu::show(width, height).ok_or("the device did not take the new size")?;
            adopt(*current);
        }
        Ok(())
    }

    /// `display selftest`.
    pub fn selftest() -> bool {
        active() && gpu::selftest()
    }

    /// Resets the device, which brings a virtio-vga back to the firmware's framebuffer: after a panic or an error,
    /// when Linux's driver cannot be asked any more.
    pub fn panic_reset() {
        if let Some(device) = virtio_gpu() {
            native::reset(device);
            console::use_firmware_framebuffer();
        }
    }
}

#[cfg(not(feature = "linux-drivers"))]
mod without {
    use alloc::string::String;
    use alloc::vec::Vec;

    /// Never made: without the Linux drivers there is no picture of theirs.
    #[derive(Clone, Copy)]
    pub struct Picture {
        pub pixels: u64,
    }

    pub fn active() -> bool {
        false
    }

    pub fn abandon() {}

    pub fn switch() -> Result<(), String> {
        Err(String::from("this kernel has no Linux drivers"))
    }

    pub fn flush(_: u32, _: u32, _: u32, _: u32) -> bool {
        false
    }

    pub fn modes() -> Vec<(u32, u32)> {
        Vec::new()
    }

    pub fn monitors() -> Vec<(u32, u32, bool, bool)> {
        Vec::new()
    }

    pub fn set_mode(_: &mut Picture, _: u32, _: u32) -> Result<(), &'static str> {
        Err("this kernel has no Linux drivers")
    }

    pub fn selftest() -> bool {
        false
    }

    pub fn panic_reset() {}
}
