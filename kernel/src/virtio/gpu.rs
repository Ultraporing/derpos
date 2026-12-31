//! A virtio-gpu 2D driver (QEMU's `virtio-vga` and `virtio-gpu-pci`): one picture in RAM that the host shows on
//! one screen. Commands go one at a time over the control queue, except that a frame's copy and its flush go
//! together. Every answer is checked: its length, its type and which request it belongs to.
//!
//! Answers raise MSI-X entry 0 where the device has MSI-X: a command that takes the host longer than a few
//! microseconds (a large copy) then sleeps until the answer instead of spinning; without it, `run` looks.

use super::{NO_VECTOR, Queue, Transport, read16, read32};
use crate::dma::Dma;
use crate::irq::Claim;
use crate::{cpu, irq, pci};
use core::sync::atomic::{AtomicUsize, Ordering};

/// The control queue's used ring and the used index the handler saw last (one device in use).
static USED: AtomicUsize = AtomicUsize::new(0);
static SEEN: AtomicUsize = AtomicUsize::new(0);

/// The wait key of `run`.
fn key() -> usize {
    &USED as *const AtomicUsize as usize
}

/// MSI-X handler: claims the message only if the device handed back an answer since the last one. Nothing else
/// the device wrote is used here.
fn answered(_: u64) -> Claim {
    let used = USED.load(Ordering::Acquire);
    if used == 0 {
        return Claim::NotMine;
    }
    // SAFETY: the used ring stays allocated for good once the device runs
    let index = unsafe { read16(used + 2) } as usize;
    if SEEN.swap(index, Ordering::AcqRel) == index {
        return Claim::NotMine;
    }
    irq::wake_key(key() as u64)
}

const QUEUE: usize = 8;
const BUFFER: usize = 1024;
const HEADER: usize = 24;

const GET_DISPLAY_INFO: u32 = 0x0100;
const RESOURCE_CREATE_2D: u32 = 0x0101;
const RESOURCE_UNREF: u32 = 0x0102;
const SET_SCANOUT: u32 = 0x0103;
const RESOURCE_FLUSH: u32 = 0x0104;
const TRANSFER_TO_HOST_2D: u32 = 0x0105;
const RESOURCE_ATTACH_BACKING: u32 = 0x0106;
const RESOURCE_DETACH_BACKING: u32 = 0x0107;
const OK_NODATA: u32 = 0x1100;
const OK_DISPLAY_INFO: u32 = 0x1101;
/// Bytes B, G, R, unused: a pixel 0x00RRGGBB as the rest of DerpOS writes it.
const B8G8R8X8: u32 = 2;
const MAX_SCANOUTS: usize = 16;
const DISPLAY_INFO: usize = HEADER + MAX_SCANOUTS * 24;

pub const MIN: (u32, u32) = (640, 480);
pub const MAX: (u32, u32) = (7680, 4320);

/// A picture the host holds, with the memory it copies from.
pub struct Picture {
    id: u32,
    pub width: u32,
    pub height: u32,
    pub memory: Dma,
}

pub struct Gpu {
    transport: Transport,
    control: Queue,
    /// The control queue raises an interrupt for answers.
    signals: bool,
    scanout: u32,
    /// Every screen (scanout) of the device as its display information gave it: size and whether the host has it
    /// on. The ones that are on, besides `scanout`, show the same picture (mirrored).
    pub monitors: [Monitor; MAX_SCANOUTS],
    pub monitor_count: usize,
    /// The size the host would like, from its display information.
    pub preferred: (u32, u32),
    next_id: u32,
}

/// One screen of the device.
#[derive(Clone, Copy, Default)]
pub struct Monitor {
    pub width: u32,
    pub height: u32,
    pub enabled: bool,
}

/// A request of the header and up to six more 32 bit words.
fn request(kind: u32, words: &[u32]) -> ([u8; HEADER + 32], usize) {
    let mut out = [0u8; HEADER + 32];
    out[..4].copy_from_slice(&kind.to_le_bytes());
    for (n, w) in words.iter().take(8).enumerate() {
        out[HEADER + 4 * n..HEADER + 4 * n + 4].copy_from_slice(&w.to_le_bytes());
    }
    (out, HEADER + 4 * words.len().min(8))
}

pub fn usable(width: u32, height: u32) -> bool {
    (MIN.0..=MAX.0).contains(&width) && (MIN.1..=MAX.1).contains(&height)
}

/// Resets the device: whoever drove it loses it, and a virtio-vga shows the firmware's framebuffer again.
#[cfg(feature = "linux-drivers")]
pub fn reset(f: pci::Function) {
    if let Some(transport) = Transport::find(f) {
        transport.reset();
    }
}

impl Gpu {
    pub fn matches(f: pci::Function) -> bool {
        f.read(0) == 0x1050_1AF4
    }

    pub fn start(f: pci::Function) -> Option<Gpu> {
        let transport = Transport::find(f)?;
        transport.begin(0)?; // no 3D, no EDID
        // queues name MSI-X entries only; plain MSI would not reach them
        let message = f.capability(0x11).is_some() && f.message_interrupt("virtio-gpu", answered, 0).is_some();
        transport.no_config_vector();
        let (control, signals) = Queue::with_vector(&transport, 0, QUEUE, BUFFER, if message { 0 } else { NO_VECTOR })?;
        if control.size < 2 {
            return None;
        }
        transport.ready();
        SEEN.store(0, Ordering::Relaxed);
        USED.store(control.used_ring(), Ordering::Release);
        // events_read, events_clear, num_scanouts, num_capsets
        let scanouts = unsafe { read32(transport.device + 8) } as usize;
        if !(1..=MAX_SCANOUTS).contains(&scanouts) {
            transport.reset();
            return None;
        }
        let mut gpu = Gpu {
            transport,
            control,
            signals,
            scanout: 0,
            monitors: [Monitor::default(); MAX_SCANOUTS],
            monitor_count: scanouts,
            preferred: (1024, 768),
            next_id: 1,
        };
        match gpu.display_info(scanouts) {
            Some((scanout, size)) => {
                gpu.scanout = scanout;
                if usable(size.0, size.1) {
                    gpu.preferred = size;
                }
                Some(gpu)
            }
            None => {
                gpu.stop();
                None
            }
        }
    }

    /// The device goes back to its first state (virtio-vga then shows its VGA picture again).
    pub fn stop(&self) {
        self.transport.reset();
    }

    /// Notes every screen; returns the first enabled one and its size (the first screen if none is enabled).
    fn display_info(&mut self, scanouts: usize) -> Option<(u32, (u32, u32))> {
        let (data, length) = request(GET_DISPLAY_INFO, &[]);
        self.run(&[(&data[..length], DISPLAY_INFO, OK_DISPLAY_INFO)])?;
        let at = self.control.buffer(1);
        let word = |offset: usize| unsafe { (at.add(offset) as *const u32).read_unaligned() };
        let mut first = None;
        let mut enabled_first = None;
        for n in 0..scanouts.min(MAX_SCANOUTS) {
            let entry = HEADER + 24 * n;
            let (width, height, enabled) = (word(entry + 8), word(entry + 12), word(entry + 16) != 0);
            self.monitors[n] = Monitor { width, height, enabled };
            if enabled {
                enabled_first.get_or_insert((n as u32, (width, height)));
            }
            first.get_or_insert((n as u32, (width, height)));
        }
        enabled_first.or(first)
    }

    /// The screen the picture is made for.
    pub fn primary(&self) -> u32 {
        self.scanout
    }

    /// Sends the commands (request, answer length, answer type expected) together and waits for all of them.
    /// None if the device did not answer in time or any answer is not the expected one.
    fn run(&mut self, commands: &[(&[u8], usize, u32)]) -> Option<()> {
        if commands.is_empty() || commands.len() * 2 > self.control.size {
            return None;
        }
        for (n, &(data, answer, _)) in commands.iter().enumerate() {
            if data.len() > BUFFER || answer > BUFFER || answer < HEADER {
                return None;
            }
            let (out, back) = (2 * n, 2 * n + 1);
            unsafe {
                core::ptr::copy_nonoverlapping(data.as_ptr(), self.control.buffer(out), data.len());
                core::ptr::write_bytes(self.control.buffer(back), 0, answer);
            }
            self.control.descriptor(out, data.len(), false, Some(back));
            self.control.descriptor(back, answer, true, None);
            self.control.push(out);
        }
        self.control.notify();
        let mut done = 0u32;
        let end = cpu::Deadline::after_ms(1000);
        while done.count_ones() < commands.len() as u32 {
            match self.control.pop() {
                Some((id, length)) => {
                    let n = id / 2;
                    // a head we did not hand over, one answered twice or an answer too short: stop using the device
                    if id % 2 != 0 || n >= commands.len() || done & 1 << n != 0 || length < HEADER {
                        return None;
                    }
                    done |= 1 << n;
                }
                None if end.expired() => return None,
                None => {
                    // spins briefly, then sleeps until the answer's interrupt (or a tick); spins without one
                    let (ring, seen) = (self.control.used_ring(), self.control.last_used());
                    irq::wait_for(key(), 100, self.signals, || unsafe { read16(ring + 2) } != seen);
                }
            }
        }
        for (n, command) in commands.iter().enumerate() {
            let kind = unsafe { (self.control.buffer(2 * n + 1) as *const u32).read_unaligned() };
            if kind != command.2 {
                return None;
            }
        }
        Some(())
    }

    fn simple(&mut self, kind: u32, words: &[u32]) -> Option<()> {
        let (data, length) = request(kind, words);
        self.run(&[(&data[..length], HEADER, OK_NODATA)])
    }

    /// A new picture of this size, shown on the screen. The memory is zeroed (black).
    pub fn show_new(&mut self, width: u32, height: u32) -> Option<Picture> {
        if !usable(width, height) {
            return None;
        }
        let bytes = (width as usize).checked_mul(height as usize)?.checked_mul(4)?;
        let length = u32::try_from(bytes).ok()?;
        let memory = Dma::new(bytes)?;
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);
        self.simple(RESOURCE_CREATE_2D, &[id, B8G8R8X8, width, height])?;
        let address = memory.phys();
        // one memory entry: address (64 bit), length, padding
        let attached =
            self.simple(RESOURCE_ATTACH_BACKING, &[id, 1, address as u32, (address >> 32) as u32, length, 0]);
        let shown = attached.and_then(|_| self.simple(SET_SCANOUT, &[0, 0, width, height, self.scanout, id]));
        let picture = Picture { id, width, height, memory };
        if shown.is_none() {
            if attached.is_some() {
                let _ = self.simple(RESOURCE_DETACH_BACKING, &[id, 0]);
            }
            let _ = self.simple(RESOURCE_UNREF, &[id, 0]);
            return None;
        }
        // the other screens that are on show the same picture; one that refuses stays as it was
        for n in 0..self.monitor_count.min(MAX_SCANOUTS) as u32 {
            if n != self.scanout && self.monitors[n as usize].enabled {
                let _ = self.simple(SET_SCANOUT, &[0, 0, width, height, n, id]);
            }
        }
        self.update(&picture, 0, 0, width, height)?;
        Some(picture)
    }

    /// The host lets go of a picture that is no longer shown. Its memory may be freed afterwards.
    pub fn release(&mut self, picture: &Picture) -> Option<()> {
        self.simple(RESOURCE_DETACH_BACKING, &[picture.id, 0])?;
        self.simple(RESOURCE_UNREF, &[picture.id, 0])
    }

    /// Copies a rectangle of the picture's memory to the host and shows it. Clipped to the picture.
    pub fn update(&mut self, picture: &Picture, x: u32, y: u32, width: u32, height: u32) -> Option<()> {
        let (x, y) = (x.min(picture.width), y.min(picture.height));
        let (width, height) = (width.min(picture.width - x), height.min(picture.height - y));
        if width == 0 || height == 0 {
            return Some(());
        }
        let offset = (y as u64 * picture.width as u64 + x as u64) * 4;
        let rect = [x, y, width, height];
        let (copy, copy_length) =
            request(TRANSFER_TO_HOST_2D, &[x, y, width, height, offset as u32, (offset >> 32) as u32, picture.id, 0]);
        let (flush, flush_length) = request(RESOURCE_FLUSH, &[rect[0], rect[1], rect[2], rect[3], picture.id, 0]);
        self.run(&[(&copy[..copy_length], HEADER, OK_NODATA), (&flush[..flush_length], HEADER, OK_NODATA)])
    }
}
