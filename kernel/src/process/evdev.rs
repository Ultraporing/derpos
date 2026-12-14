//! The event devices of Linux: /dev/input/event0 is the keyboard, event1 the mouse. A program reads
//! `struct input_event` records from them (events.rs makes them), waits for them with poll, and asks about
//! the device with the EVIOC ioctls. Writing events (injecting input) is refused.

use super::events::{BUTTONS, EVENT_SIZE, Events, KEYBOARD, MOUSE};
use super::*;

const O_NONBLOCK: u64 = 0o4000;
const EVIOCGRAB: u64 = 0x4004_4590;
/// The highest key code (KEY_MAX) and what its bitmap takes.
const KEY_BYTES: usize = 0x300 / 8;

/// An open event device. Copies (dup, fork) are counted, so that the queue and a grab end with the last one.
pub(super) struct Device {
    events: Arc<Events>,
    which: usize,
    nonblock: bool,
}

impl Device {
    fn new(events: &Arc<Events>, which: usize, nonblock: bool) -> Device {
        events.count(which, true);
        Device { events: events.clone(), which, nonblock }
    }
}

impl Clone for Device {
    fn clone(&self) -> Device {
        Device::new(&self.events, self.which, self.nonblock)
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        self.events.count(self.which, false);
    }
}

/// Which device a path names.
fn device_of(path: &str) -> Option<usize> {
    match path {
        "/dev/input/event0" => Some(KEYBOARD),
        "/dev/input/event1" => Some(MOUSE),
        _ => None,
    }
}

/// Is `path` an event device (for stat)?
pub(super) fn is_device(path: &str) -> bool {
    device_of(path).is_some()
}

/// The names in /dev/input, for a program that looks for devices.
pub(super) fn listing(path: &str) -> Option<Vec<(String, u8, u64)>> {
    (path.trim_end_matches('/') == "/dev/input")
        .then(|| ["event0", "event1"].iter().map(|n| (String::from(*n), b'f', 0)).collect())
}

/// The bitmap answered by EVIOCGBIT for event type `kind` (0: the types themselves).
fn bits(which: usize, kind: u64) -> Vec<u8> {
    let mut map = alloc::vec![0u8; KEY_BYTES];
    let mut set = |bit: usize| map[bit / 8] |= 1 << (bit % 8);
    match (kind, which) {
        (0, KEYBOARD) => [0, 1].into_iter().for_each(&mut set), // EV_SYN, EV_KEY
        (0, _) => [0, 1, 2, 3].into_iter().for_each(&mut set),  // and EV_REL, EV_ABS
        (1, KEYBOARD) => (1..=88).chain(96..=111).chain(125..=127).for_each(&mut set),
        (1, _) => BUTTONS.iter().for_each(|&(_, code)| set(code as usize)),
        (2, MOUSE) => [0, 1, 8].into_iter().for_each(&mut set), // REL_X, REL_Y, REL_WHEEL
        (3, MOUSE) => [0, 1].into_iter().for_each(&mut set),    // ABS_X, ABS_Y (a tablet)
        _ => {}
    }
    map
}

impl Process {
    /// open for /dev/input/event*: None if the path is not an event device.
    pub(super) fn open_device(&mut self, path: &str, flags: u64, free: usize) -> Option<i64> {
        let which = device_of(path)?;
        if flags & 3 > 2 {
            return Some(EINVAL);
        }
        let device = Device::new(&self.shared.events, which, flags & O_NONBLOCK != 0);
        let file = OpenFile {
            pipe: None,
            device: Some(device),
            path: path.into(),
            data: Vec::new(),
            at: Arc::default(),
            writing: false,
            dir: false,
            ranged: None,
        };
        Some(self.add_file(Some(file), free))
    }

    /// The device of a descriptor, as the queue and whether reads wait.
    pub(super) fn device(&mut self, descriptor: u64) -> Option<(usize, bool)> {
        self.file(descriptor).and_then(|f| f.device.as_ref()).map(|d| (d.which, d.nonblock))
    }

    /// fcntl F_SETFL: only O_NONBLOCK of an event device is looked at; for everything else it means nothing here.
    pub(super) fn set_status_flags(&mut self, descriptor: u64, flags: u64) -> i64 {
        if let Some(device) = self.file(descriptor).and_then(|f| f.device.as_mut()) {
            device.nonblock = flags & O_NONBLOCK != 0;
        }
        0
    }

    /// fcntl F_GETFL: O_NONBLOCK of an event device, else 0 (read only).
    pub(super) fn status_flags(&mut self, descriptor: u64) -> i64 {
        match self.device(descriptor) {
            Some((_, true)) => O_NONBLOCK as i64,
            _ => 0,
        }
    }

    /// read on an event device: whole records, at least one (or EAGAIN without waiting).
    pub(super) fn read_device(&mut self, which: usize, nonblock: bool, address: u64, length: u64) -> i64 {
        // a 32 bit program's records have a time of two 32 bit words: 8 bytes less
        let narrow = self.compat_root != 0;
        let size = if narrow { EVENT_SIZE - 8 } else { EVENT_SIZE };
        if length < size as u64 {
            return EINVAL;
        }
        let records = (length as usize / size).min(64);
        loop {
            if !self.accessible(address, (records * size) as u64, true) {
                return EFAULT;
            }
            let mut data = self.shared.events.take(which, records);
            if narrow {
                data = data.chunks_exact(EVENT_SIZE).flat_map(|r| [&r[..4], &r[8..12], &r[16..]].concat()).collect();
            }
            if !data.is_empty() {
                // SAFETY: `accessible` checked that these bytes of the program's memory are mapped and writable,
                // and `data` holds at most `records` records.
                unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), address as *mut u8, data.len()) }
                return data.len() as i64;
            }
            if nonblock {
                return EAGAIN;
            }
            if self.interrupted() {
                return EINTR;
            }
            self.sleep_unlocked(key(&*self.shared.events));
        }
    }

    /// The EVIOC ioctls of an event device.
    pub(super) fn device_ioctl(&mut self, which: usize, request: u64, argument: u64) -> i64 {
        let (dir, size, nr) = (request >> 30, (request >> 16 & 0x3FFF) as usize, request & 0xFF);
        if request >> 8 & 0xFF != b'E' as u64 {
            return ENOTTY;
        }
        if request == EVIOCGRAB {
            // only the keyboard can be grabbed: its keys then reach the device and not the terminal
            if which == KEYBOARD {
                self.shared.events.set_grab(argument != 0);
            }
            return 0;
        }
        if dir != 2 {
            return EINVAL;
        }
        let keyboard = which == KEYBOARD;
        let data: Vec<u8> = match nr {
            0x01 => 0x01_0001u32.to_le_bytes().to_vec(), // EVIOCGVERSION
            0x02 => {
                // EVIOCGID: struct input_id, the bus is BUS_I8042
                [0x11u16, 1, if keyboard { 1 } else { 2 }, 0xAB41].iter().flat_map(|w| w.to_le_bytes()).collect()
            }
            0x06 => (if keyboard { &b"DerpOS keyboard\0"[..] } else { &b"DerpOS mouse\0"[..] }).to_vec(), // EVIOCGNAME
            0x07 => (if keyboard { &b"isa0060/serio0/input0\0"[..] } else { &b"isa0060/serio1/input0\0"[..] }).to_vec(),
            0x08 => return ENOENT,                           // EVIOCGUNIQ: no serial number
            0x09 | 0x18..=0x1B => alloc::vec![0; KEY_BYTES], // properties; keys, LEDs, sounds, switches held: none known
            0x20..=0x3F => bits(which, nr - 0x20),           // EVIOCGBIT
            0x40 | 0x41 if !keyboard => {
                // EVIOCGABS: struct input_absinfo of ABS_X or ABS_Y, parts of 0xFFFF of the screen
                [0i32, 0, 0xFFFF, 0, 0, 0].iter().flat_map(|w| w.to_le_bytes()).collect()
            }
            _ => return EINVAL,
        };
        let n = data.len().min(size);
        if !self.accessible(argument, n as u64, true) {
            return EFAULT;
        }
        // SAFETY: `accessible` checked that `n` bytes at `argument` are mapped and writable; `n` is at most the
        // size the request names and at most `data.len()`.
        unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), argument as *mut u8, n) }
        match nr {
            0x01 | 0x02 | 0x40..=0x7F => 0,
            _ => n as i64,
        }
    }

    /// poll: event devices are ready when a record waits; terminals, pipes and files always are. Waits up to
    /// `timeout` milliseconds (negative: no limit) while nothing is ready.
    pub(super) fn poll(&mut self, entries: u64, count: u64, timeout: i32) -> i64 {
        let deadline = (timeout > 0).then(|| cpu::ticks() + (timeout as u64 * cpu::TIMER_HZ).div_ceil(1000));
        loop {
            if count > 16 || !self.accessible(entries, count * 8, true) {
                return if count > 16 { EINVAL } else { EFAULT };
            }
            let mut ready = 0;
            for i in 0..count {
                let entry = (entries + i * 8) as *mut u8;
                // SAFETY: the `count` entries of 8 bytes were checked to be mapped and writable above.
                let (descriptor, events) =
                    unsafe { ((entry as *const i32).read_unaligned(), (entry.add(4) as *const i16).read_unaligned()) };
                let valid =
                    (0..=2).contains(&descriptor) || (descriptor >= 3 && self.file(descriptor as u64).is_some());
                let revents: i16 = match self.device(descriptor as u64) {
                    _ if !valid => 0x20,                                                    // POLLNVAL
                    Some((which, _)) if self.shared.events.waiting(which) => events & 0x41, // POLLIN, POLLRDNORM
                    Some(_) => 0,
                    None => events & 5,
                };
                // SAFETY: as above.
                unsafe { (entry.add(6) as *mut i16).write_unaligned(revents) }
                ready += (revents != 0) as i64;
            }
            if ready > 0 || timeout == 0 || deadline.is_some_and(|d| cpu::ticks() >= d) {
                return ready;
            }
            if self.interrupted() {
                return EINTR;
            }
            self.sleep_unlocked(key(&*self.shared.events));
        }
    }
}
