//! Secure Boot: the SBAT metadata of the image and the firmware's state.

use crate::efi;
use core::sync::atomic::{AtomicU8, Ordering};

/// SBAT (generation numbers for revocation), read by shim, which refuses to
/// start an image without it. The first number on the derpos line is raised
/// only to revoke older builds after a Secure Boot relevant hole.
const SBAT_TEXT: &str = concat!(
    "sbat,1,SBAT Version,sbat,1,https://github.com/rhboot/shim/blob/main/SBAT.md\n",
    "derpos,1,DerpOS,derpos,",
    env!("CARGO_PKG_VERSION"),
    ",https://github.com/Ultraporing/derpos\n",
);

#[used]
#[unsafe(no_mangle)]
#[unsafe(link_section = ".sbat")]
static DERPOS_SBAT: [u8; SBAT_TEXT.len()] = {
    let mut bytes = [0; SBAT_TEXT.len()];
    let mut i = 0;
    while i < bytes.len() {
        bytes[i] = SBAT_TEXT.as_bytes()[i];
        i += 1;
    }
    bytes
};

// The variables "SecureBoot" and "SetupMode" as read at boot.
static SECURE_BOOT: AtomicU8 = AtomicU8::new(UNKNOWN);
static SETUP_MODE: AtomicU8 = AtomicU8::new(UNKNOWN);
const UNKNOWN: u8 = 0xFF;

/// A one byte global variable, UNKNOWN if the firmware does not have it.
fn variable(runtime: &efi::RuntimeServices, name: &str) -> u8 {
    let mut wide = [0u16; 16];
    for (to, from) in wide.iter_mut().zip(name.encode_utf16()) {
        *to = from;
    }
    let (mut value, mut size) = (0u8, 1usize);
    let status =
        (runtime.get_variable)(wide.as_ptr(), &efi::GLOBAL_VARIABLE_GUID, core::ptr::null_mut(), &mut size, &mut value);
    if efi::is_error(status) || size != 1 { UNKNOWN } else { value }
}

/// Call before ExitBootServices.
pub fn read(runtime: &efi::RuntimeServices) {
    SECURE_BOOT.store(variable(runtime, "SecureBoot"), Ordering::Relaxed);
    SETUP_MODE.store(variable(runtime, "SetupMode"), Ordering::Relaxed);
}

/// What the firmware reported. This is information, not a security check.
pub fn state() -> &'static str {
    match (SECURE_BOOT.load(Ordering::Relaxed), SETUP_MODE.load(Ordering::Relaxed)) {
        (1, 0) => "enabled",
        (_, 1) => "disabled (setup mode: no platform key)",
        (0, _) => "disabled",
        (UNKNOWN, _) => "not supported by this firmware",
        _ => "unknown",
    }
}
