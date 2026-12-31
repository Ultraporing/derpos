//! The card node: what a program that owns the screen does (a compositor or a game without a desktop).

use super::abi::*;
use std::sync::atomic::AtomicU32;
use std::sync::atomic::Ordering::Relaxed;

pub struct Screen {
    pub fd: i32,
    pub crtc: u32,
    pub connector: u32,
    pub mode: Mode,
}

/// A dumb buffer, mapped and made a framebuffer.
pub struct Buffer {
    pub dumb: Dumb,
    pub framebuffer: u32,
    pub offset: u64,
    pub at: isize,
}

impl Buffer {
    /// Shared with the device, a child and other mappings, so atomic.
    pub fn pixel(&self, index: usize) -> &AtomicU32 {
        assert!(index < self.dumb.size as usize / 4);
        // SAFETY: inside the mapping made in `buffer`, which stays while the test uses it
        unsafe { AtomicU32::from_ptr((self.at as *mut u32).add(index)) }
    }

    fn fill(&self, color: u32) {
        for i in 0..self.dumb.size as usize / 4 {
            self.pixel(i).store(color, Relaxed);
        }
    }
}

pub fn screen() -> Option<Screen> {
    let fd = open(CARD, O_RDWR | O_CLOEXEC | O_NONBLOCK)?;
    let mut res = Resources::default();
    if ioctl(fd, GETRESOURCES, &mut res) != 0 {
        return None;
    }
    let mut crtcs = vec![0u32; res.counts[1] as usize];
    let mut connectors = vec![0u32; res.counts[2] as usize];
    res.pointers = [0, crtcs.as_mut_ptr() as u64, connectors.as_mut_ptr() as u64, 0];
    res.counts = [0, crtcs.len() as u32, connectors.len() as u32, 0];
    if ioctl(fd, GETRESOURCES, &mut res) != 0 {
        return None;
    }
    for &id in &connectors {
        let mut connector = Connector { id, ..Default::default() };
        if ioctl(fd, GETCONNECTOR, &mut connector) != 0 || connector.counts[0] == 0 {
            continue;
        }
        let mut modes = vec![Mode::default(); connector.counts[0] as usize];
        connector.pointers = [0, modes.as_mut_ptr() as u64, 0, 0];
        connector.counts = [modes.len() as u32, 0, 0];
        if ioctl(fd, GETCONNECTOR, &mut connector) == 0 && connector.connection == 1 {
            return Some(Screen { fd, crtc: *crtcs.first()?, connector: id, mode: modes[0] });
        }
    }
    None
}

pub fn buffer(fd: i32, width: u32, height: u32) -> Option<Buffer> {
    let mut dumb = Dumb { width, height, bpp: 32, ..Default::default() };
    if ioctl(fd, CREATE_DUMB, &mut dumb) != 0 {
        return None;
    }
    let mut fb = Framebuffer { width, height, pitch: dumb.pitch, bpp: 32, depth: 24, handle: dumb.handle, id: 0 };
    let mut map = MapDumb { handle: dumb.handle, ..Default::default() };
    if ioctl(fd, ADDFB, &mut fb) != 0 || ioctl(fd, MAP_DUMB, &mut map) != 0 {
        return None;
    }
    let at = mmap(0, dumb.size as usize, PROT_READ | PROT_WRITE, MAP_SHARED, fd, map.offset);
    (at > 0).then_some(Buffer { dumb, framebuffer: fb.id, offset: map.offset, at })
}

pub fn set(screen: &Screen, framebuffer: u32) -> i32 {
    let connectors = [screen.connector];
    let mut crtc = Crtc {
        connectors: connectors.as_ptr() as u64,
        count: 1,
        id: screen.crtc,
        framebuffer,
        mode_valid: 1,
        mode: screen.mode,
        ..Default::default()
    };
    ioctl(screen.fd, SETCRTC, &mut crtc)
}

/// Flips to `framebuffer` and waits for the event of the flip.
fn flip(screen: &Screen, framebuffer: u32, user_data: u64) -> bool {
    let mut flip = Flip { crtc: screen.crtc, framebuffer, flags: 1, user_data, ..Default::default() };
    if ioctl(screen.fd, PAGE_FLIP, &mut flip) != 0 || !poll_in(screen.fd, 2000) {
        return false;
    }
    // struct drm_event_vblank: type 2 (flip complete), length 32, the program's number
    let mut event = [0u64; 8];
    let got = read(screen.fd, event.as_mut_ptr().cast(), 64);
    got == 32 && event[0] == (32 << 32 | 2) && event[1] == user_data
}

pub fn run() {
    let Some(screen) = screen() else {
        println!("dri: no screen, error {}", errno());
        return;
    };
    let (width, height) = (screen.mode.horizontal[0] as u32, screen.mode.vertical[0] as u32);
    println!("dri: screen {width}x{height}");
    let (Some(first), Some(second)) = (buffer(screen.fd, width, height), buffer(screen.fd, width, height)) else {
        println!("dri: no buffers, error {}", errno());
        return;
    };
    first.fill(0x0030_70C0);
    second.fill(0x00C0_7030);
    println!(
        "dri: mapped buffers hold {}",
        first.pixel(100).load(Relaxed) == 0x0030_70C0 && second.pixel(100).load(Relaxed) == 0x00C0_7030
    );
    println!("dri: mode set {}", set(&screen, first.framebuffer) == 0);
    let flips =
        (0..6u64).all(|i| flip(&screen, if i % 2 == 0 { second.framebuffer } else { first.framebuffer }, 7 + i));
    println!("dri: page flips with events {flips}");
    let mut event = 0u64;
    let none = read(screen.fd, (&mut event as *mut u64).cast(), 8);
    println!("dri: no event left {}", none == -1 && errno() == EAGAIN);
    prime(&screen, &first);
    shared_with_child(&first);
    // the mapping keeps the buffer after its handle, framebuffer and file are gone
    let mut handle = first.dumb.handle;
    ioctl(screen.fd, DESTROY_DUMB, &mut handle);
    close(screen.fd);
    first.pixel(200).store(42, Relaxed);
    let kept = first.pixel(200).load(Relaxed) == 42 && first.pixel(100).load(Relaxed) == 0x0030_70C0;
    println!("dri: mapping outlives the file {kept}");
    let gone = munmap(first.at, first.dumb.size as usize) | munmap(second.at, second.dumb.size as usize);
    println!("dri: unmapped {}", gone == 0);
}

/// The buffer as a dma-buf: its size, a second mapping with the same memory, and back to the same handle.
fn prime(screen: &Screen, buffer: &Buffer) {
    let mut prime = Prime { handle: buffer.dumb.handle, flags: (O_CLOEXEC | O_RDWR) as u32, fd: -1 };
    if ioctl(screen.fd, PRIME_HANDLE_TO_FD, &mut prime) != 0 {
        println!("dri: no dma-buf, error {}", errno());
        return;
    }
    let size = buffer.dumb.size as usize;
    let other = mmap(0, size, PROT_READ | PROT_WRITE, MAP_SHARED, prime.fd, 0);
    let mut same = false;
    if other > 0 {
        buffer.pixel(300).store(0x1234, Relaxed);
        // SAFETY: the second mapping of `size` bytes
        same = unsafe { *(other as *const u32).add(300) } == 0x1234;
        munmap(other, size);
        buffer.pixel(300).store(0x0030_70C0, Relaxed);
    }
    let mut back = Prime { fd: prime.fd, ..Default::default() };
    let imported = ioctl(screen.fd, PRIME_FD_TO_HANDLE, &mut back) == 0 && back.handle == buffer.dumb.handle;
    println!("dri: dma-buf size {}, same memory {same}, imported {imported}", seek_end(prime.fd) as u64 == size as u64);
    close(prime.fd);
}

/// fork: the child's writes to the mapping are the parent's.
fn shared_with_child(buffer: &Buffer) {
    unsafe extern "C" {
        fn fork() -> i32;
        fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
        fn _exit(code: i32) -> !;
    }
    buffer.pixel(400).store(1, Relaxed);
    // SAFETY: the child only writes to the mapping and ends
    let child = unsafe { fork() };
    if child == 0 {
        buffer.pixel(400).fetch_add(1, Relaxed);
        // SAFETY: ends the child
        unsafe { _exit(0) }
    }
    let mut status = 0;
    // SAFETY: waits for the child just made
    unsafe { waitpid(child, &mut status, 0) };
    println!("dri: mapping shared with a child {}", buffer.pixel(400).load(Relaxed) == 2);
    buffer.pixel(400).store(0x0030_70C0, Relaxed);
}

/// Holds a picture on the screen for a while: for a look at the screen.
pub fn show() {
    let Some(screen) = screen() else {
        println!("dri: no screen, error {}", errno());
        return;
    };
    let (width, height) = (screen.mode.horizontal[0] as u32, screen.mode.vertical[0] as u32);
    let Some(picture) = buffer(screen.fd, width, height) else {
        println!("dri: no buffer, error {}", errno());
        return;
    };
    picture.fill(0x0030_70C0);
    set(&screen, picture.framebuffer);
    println!("dri: showing");
    std::thread::sleep(std::time::Duration::from_secs(8));
    // ends with everything open and mapped: the system cleans up
    println!("dri: leaving");
}
