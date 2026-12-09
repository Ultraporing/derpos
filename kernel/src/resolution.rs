//! The screen resolution. Only the firmware can change it, and only before `exit_boot_services`, so the choice
//! lies in a small file on the boot partition and counts from the next start. A new choice is tried once: it is
//! marked as seen before the mode is set, so a screen that stays black is back to normal after any restart. It
//! stays only when the user keeps it. Without a writable file nothing new is tried; the `readonly` build leaves
//! the firmware's mode alone.

use crate::efi;
use crate::sync::Lock;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::ptr::null_mut;
use core::sync::atomic::{AtomicBool, Ordering};

pub const FILE_NAME: &str = "derpos.res";
const LENGTH: usize = 16;
const MAX_MODES: u32 = 64;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    /// Chosen, to be tried at the next start.
    Try,
    /// Tried and not kept.
    Seen,
    Keep,
    /// The firmware's own mode.
    Off,
}

const STATES: [(State, &str); 4] =
    [(State::Try, "try"), (State::Seen, "saw"), (State::Keep, "yes"), (State::Off, "off")];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Choice {
    pub width: u32,
    pub height: u32,
    pub state: State,
}

impl Choice {
    /// Always `LENGTH` bytes, so that the boot code can overwrite it in place.
    pub fn text(self) -> [u8; LENGTH] {
        let state = STATES.iter().find(|s| s.0 == self.state).map_or("off", |s| s.1);
        let mut text = *b"00000x00000 off\n";
        for (at, mut value) in [(4, self.width.min(99999)), (10, self.height.min(99999))] {
            for digit in 0..5 {
                text[at - digit] = b'0' + (value % 10) as u8;
                value /= 10;
            }
        }
        text[12..15].copy_from_slice(state.as_bytes());
        text
    }

    /// Anything but the exact form is no choice.
    pub fn parse(data: &[u8]) -> Option<Choice> {
        let text = core::str::from_utf8(data).ok().filter(|t| t.len() == LENGTH && t.is_ascii())?;
        let number = |s: &str| s.bytes().all(|b| b.is_ascii_digit()).then(|| s.parse().ok()).flatten();
        let (width, height) = (number(&text[..5])?, number(&text[6..11])?);
        let state = STATES.iter().find(|s| s.1 == &text[12..15])?.0;
        (&text[5..6] == "x" && &text[11..12] == " " && &text[15..] == "\n").then_some(Choice { width, height, state })
    }
}

/// What the firmware offers (it can only be asked before it is left). Fixed size: this is filled before the kernel
/// has a heap. Unused places are zero.
static MODES: Lock<[(u32, u32); MAX_MODES as usize]> = Lock::new([(0, 0); MAX_MODES as usize]);
/// This start tries a new resolution.
static TRIAL: AtomicBool = AtomicBool::new(false);

pub fn modes() -> Vec<(u32, u32)> {
    let mut list: Vec<(u32, u32)> = MODES.lock().iter().copied().filter(|m| m.0 != 0).collect();
    list.sort_unstable();
    list
}

pub fn on_trial() -> bool {
    TRIAL.load(Ordering::Relaxed)
}

pub fn trial_over() {
    TRIAL.store(false, Ordering::Relaxed);
}

#[repr(C)]
struct FileSystemProtocol {
    revision: u64,
    open_volume: extern "efiapi" fn(*mut FileSystemProtocol, *mut *mut File) -> efi::Status,
}

#[repr(C)]
struct File {
    revision: u64,
    open: extern "efiapi" fn(*mut File, *mut *mut File, *const u16, u64, u64) -> efi::Status,
    close: extern "efiapi" fn(*mut File) -> efi::Status,
    delete: *const c_void,
    read: extern "efiapi" fn(*mut File, *mut usize, *mut u8) -> efi::Status,
    write: extern "efiapi" fn(*mut File, *mut usize, *const u8) -> efi::Status,
    get_position: *const c_void,
    set_position: extern "efiapi" fn(*mut File, u64) -> efi::Status,
    get_info: *const c_void,
    set_info: *const c_void,
    flush: extern "efiapi" fn(*mut File) -> efi::Status,
}

const READ: u64 = 1;
const WRITE: u64 = 2;

/// The choice file of the partition `image` came from, opened through the firmware.
fn open(boot: &efi::BootServices, image: efi::Handle, mode: u64) -> Option<&'static mut File> {
    let device = efi::boot_device(boot, image)?;
    let mut protocol: *mut c_void = null_mut();
    if efi::is_error((boot.handle_protocol)(device, &efi::FILE_SYSTEM_GUID, &mut protocol)) || protocol.is_null() {
        return None;
    }
    let protocol = protocol as *mut FileSystemProtocol;
    let mut root: *mut File = null_mut();
    // SAFETY: the firmware's protocol of this device, used before `exit_boot_services`.
    if efi::is_error(unsafe { ((*protocol).open_volume)(protocol, &mut root) }) || root.is_null() {
        return None;
    }
    let mut name = [0u16; 16];
    for (to, from) in name.iter_mut().zip(FILE_NAME.encode_utf16()) {
        *to = from;
    }
    let mut file: *mut File = null_mut();
    // SAFETY: as above; `root` was just opened and the name ends in a zero.
    unsafe {
        let status = ((*root).open)(root, &mut file, name.as_ptr(), mode, 0);
        ((*root).close)(root);
        if efi::is_error(status) { None } else { file.as_mut() }
    }
}

/// The stored choice; a `Try` has been turned into `Seen` on the medium, or is not returned.
fn stored(boot: &efi::BootServices, image: efi::Handle) -> Option<Choice> {
    let file = open(boot, image, READ | WRITE).or_else(|| open(boot, image, READ))?;
    let at: *mut File = file;
    let mut data = [0u8; LENGTH + 1];
    let mut size = data.len();
    let read = !efi::is_error((file.read)(at, &mut size, data.as_mut_ptr()));
    let choice = Choice::parse(data.get(..size).filter(|_| read).unwrap_or(&[]));
    let marked = choice.filter(|c| c.state == State::Try).map(|c| {
        let text = Choice { state: State::Seen, ..c }.text();
        let mut size = text.len();
        !efi::is_error((file.set_position)(at, 0))
            && !efi::is_error((file.write)(at, &mut size, text.as_ptr()))
            && size == text.len()
            && !efi::is_error((file.flush)(at))
    });
    (file.close)(at);
    choice.filter(|_| marked != Some(false))
}

/// Lists the modes and sets the chosen one. Call before the screen mode is read.
pub fn at_boot(boot: &efi::BootServices, image: efi::Handle, gop: *mut efi::Gop) {
    // SAFETY: the firmware's graphics protocol, used before `exit_boot_services`.
    let count = unsafe { (*(*gop).mode).max_mode }.min(MAX_MODES);
    // (mode number, width, height)
    let mut found = [(0u32, 0u32, 0u32); MAX_MODES as usize];
    let mut used = 0;
    for number in 0..count {
        let (mut size, mut info) = (0, core::ptr::null::<efi::GopModeInfo>());
        // SAFETY: as above.
        let status = unsafe { ((*gop).query_mode)(gop, number, &mut size, &mut info) };
        if efi::is_error(status) || info.is_null() || size < size_of::<efi::GopModeInfo>() {
            continue;
        }
        // SAFETY: the firmware filled `size` bytes.
        let info = unsafe { &*info };
        let usable = info.pixel_format <= 1 && info.width >= 640 && info.height >= 480;
        if usable && !found.iter().any(|m| (m.1, m.2) == (info.width, info.height)) {
            found[used] = (number, info.width, info.height);
            used += 1;
        }
    }
    for (to, from) in MODES.lock().iter_mut().zip(&found) {
        *to = (from.1, from.2);
    }
    if cfg!(feature = "readonly") {
        return;
    }
    let Some(choice) = stored(boot, image).filter(|c| matches!(c.state, State::Try | State::Keep)) else { return };
    let Some(&(number, ..)) = found.iter().find(|m| (m.1, m.2) == (choice.width, choice.height)) else { return };
    // SAFETY: as above; the number is one the firmware just offered.
    if !efi::is_error(unsafe { ((*gop).set_mode)(gop, number) }) {
        TRIAL.store(choice.state == State::Try, Ordering::Relaxed);
    }
}

pub fn selftest() -> bool {
    let choice = Choice { width: 1280, height: 720, state: State::Try };
    let text = choice.text();
    text == *b"01280x00720 try\n"
        && Choice::parse(&text) == Some(choice)
        && Choice::parse(b"01280x00720 yes").is_none()
        && Choice::parse(b"+1280x00720 yes\n").is_none()
        && Choice::parse(b"01280x00720 maybe\n").is_none()
}
