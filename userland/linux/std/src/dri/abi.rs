//! The structures and numbers of Linux's include/uapi/drm and sync_file.h that the test uses, and the system calls.

use std::ffi::{c_char, c_int, c_long, c_void};

unsafe extern "C" {
    pub fn syscall(number: c_long, ...) -> c_long;
}

pub const CARD: &[u8] = b"/dev/dri/card0\0";
pub const RENDER: &[u8] = b"/dev/dri/renderD128\0";
pub const O_RDWR: c_int = 2;
pub const O_NONBLOCK: c_int = 0o4000;
pub const O_CLOEXEC: c_int = 0o2000000;
pub const PROT_READ: c_int = 1;
pub const PROT_WRITE: c_int = 2;
pub const MAP_SHARED: c_int = 1;
pub const MAP_PRIVATE: c_int = 2;
pub const MAP_FIXED: c_int = 0x10;
pub const EINTR: i32 = 4;
pub const EAGAIN: i32 = 11;
pub const EACCES: i32 = 13;
pub const EFAULT: i32 = 14;
pub const EINVAL: i32 = 22;
pub const ENOTTY: i32 = 25;

const fn number(direction: u32, kind: u8, nr: u8, size: usize) -> u64 {
    ((direction << 30) | ((size as u32) << 16) | ((kind as u32) << 8) | nr as u32) as u64
}
const fn iowr(nr: u8, size: usize) -> u64 {
    number(3, b'd', nr, size)
}

pub const VERSION: u64 = iowr(0x00, size_of::<Version>());
pub const SET_MASTER: u64 = number(0, b'd', 0x1E, 0);
pub const DROP_MASTER: u64 = number(0, b'd', 0x1F, 0);
pub const PRIME_HANDLE_TO_FD: u64 = iowr(0x2D, size_of::<Prime>());
pub const PRIME_FD_TO_HANDLE: u64 = iowr(0x2E, size_of::<Prime>());
pub const GETRESOURCES: u64 = iowr(0xA0, size_of::<Resources>());
pub const SETCRTC: u64 = iowr(0xA2, size_of::<Crtc>());
pub const GETCONNECTOR: u64 = iowr(0xA7, size_of::<Connector>());
pub const ADDFB: u64 = iowr(0xAE, size_of::<Framebuffer>());
pub const PAGE_FLIP: u64 = iowr(0xB0, size_of::<Flip>());
pub const CREATE_DUMB: u64 = iowr(0xB2, size_of::<Dumb>());
pub const MAP_DUMB: u64 = iowr(0xB3, size_of::<MapDumb>());
pub const DESTROY_DUMB: u64 = iowr(0xB4, 4);
pub const SYNCOBJ_CREATE: u64 = iowr(0xBF, 8);
pub const SYNCOBJ_DESTROY: u64 = iowr(0xC0, 8);
pub const SYNCOBJ_HANDLE_TO_FD: u64 = iowr(0xC1, size_of::<SyncobjHandle>());
pub const SYNCOBJ_FD_TO_HANDLE: u64 = iowr(0xC2, size_of::<SyncobjHandle>());
pub const SYNCOBJ_WAIT: u64 = iowr(0xC3, size_of::<SyncobjWait>());
pub const SYNC_MERGE: u64 = number(3, b'>', 3, size_of::<SyncMerge>());
pub const SYNC_FILE_INFO: u64 = number(3, b'>', 4, size_of::<SyncInfo>());
pub const SYNCOBJ_SIGNALED: u32 = 1;
pub const WAIT_FOR_SUBMIT: u32 = 2;

#[repr(C)]
pub struct Version {
    pub numbers: [i32; 3],
    pub name_len: usize,
    pub name: *mut u8,
    pub date_len: usize,
    pub date: *mut u8,
    pub desc_len: usize,
    pub desc: *mut u8,
}
impl Default for Version {
    fn default() -> Version {
        let null = std::ptr::null_mut();
        Version { numbers: [0; 3], name_len: 0, name: null, date_len: 0, date: null, desc_len: 0, desc: null }
    }
}

#[repr(C)]
#[derive(Default)]
pub struct Prime {
    pub handle: u32,
    pub flags: u32,
    pub fd: i32,
}

/// `fbs`, `crtcs`, `connectors`, `encoders`.
#[repr(C)]
#[derive(Default)]
pub struct Resources {
    pub pointers: [u64; 4],
    pub counts: [u32; 4],
    pub limits: [u32; 4],
}

/// `pointers`: encoders, modes, properties, their values; `counts`: modes, properties, encoders.
#[repr(C)]
#[derive(Default)]
pub struct Connector {
    pub pointers: [u64; 4],
    pub counts: [u32; 3],
    pub encoder: u32,
    pub id: u32,
    pub kind: [u32; 2],
    pub connection: u32,
    pub size: [u32; 3],
    pub pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Mode {
    pub clock: u32,
    pub horizontal: [u16; 5],
    pub vertical: [u16; 5],
    pub refresh: u32,
    pub flags: u32,
    pub kind: u32,
    pub name: [u8; 32],
}

#[repr(C)]
#[derive(Default)]
pub struct Crtc {
    pub connectors: u64,
    pub count: u32,
    pub id: u32,
    pub framebuffer: u32,
    pub at: [u32; 2],
    pub gamma: u32,
    pub mode_valid: u32,
    pub mode: Mode,
}

#[repr(C)]
#[derive(Default)]
pub struct Dumb {
    pub height: u32,
    pub width: u32,
    pub bpp: u32,
    pub flags: u32,
    pub handle: u32,
    pub pitch: u32,
    pub size: u64,
}

#[repr(C)]
#[derive(Default)]
pub struct MapDumb {
    pub handle: u32,
    pub pad: u32,
    pub offset: u64,
}

#[repr(C)]
#[derive(Default)]
pub struct Framebuffer {
    pub id: u32,
    pub width: u32,
    pub height: u32,
    pub pitch: u32,
    pub bpp: u32,
    pub depth: u32,
    pub handle: u32,
}

#[repr(C)]
#[derive(Default)]
pub struct Flip {
    pub crtc: u32,
    pub framebuffer: u32,
    pub flags: u32,
    pub reserved: u32,
    pub user_data: u64,
}

#[repr(C)]
#[derive(Default)]
pub struct SyncobjHandle {
    pub handle: u32,
    pub flags: u32,
    pub fd: i32,
    pub pad: u32,
    pub point: u64,
}

#[repr(C)]
#[derive(Default)]
pub struct SyncobjWait {
    pub handles: u64,
    pub timeout: i64,
    pub count: u32,
    pub flags: u32,
    pub first: u32,
    pub pad: u32,
    pub deadline: u64,
}

#[repr(C)]
#[derive(Default)]
pub struct SyncMerge {
    pub name: [u8; 32],
    pub fd2: i32,
    pub fence: i32,
    pub flags: u32,
    pub pad: u32,
}

#[repr(C)]
#[derive(Default)]
pub struct SyncInfo {
    pub name: [u8; 32],
    pub status: i32,
    pub flags: u32,
    pub fences: u32,
    pub pad: u32,
    pub info: u64,
}

pub fn errno() -> i32 {
    std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
}

pub fn open(path: &[u8], flags: c_int) -> Option<i32> {
    // SAFETY: open with a NUL terminated path
    let fd = unsafe { syscall(2, path.as_ptr() as *const c_char, flags) };
    (fd >= 0).then_some(fd as i32)
}

pub fn close(fd: i32) -> i32 {
    // SAFETY: close
    unsafe { syscall(3, fd) as i32 }
}

/// ioctl with whatever pointer: the kernel has to check it.
pub fn ioctl<T>(fd: i32, request: u64, argument: *mut T) -> i32 {
    // SAFETY: the structures above have the sizes their numbers say
    unsafe { syscall(16, fd, request, argument) as i32 }
}

/// (st_mode, st_rdev)
pub fn stat(fd: i32) -> (u32, u64) {
    let mut out = [0u8; 144];
    // SAFETY: fstat fills 144 bytes
    unsafe { syscall(5, fd, out.as_mut_ptr()) };
    (u32::from_le_bytes(out[24..28].try_into().unwrap()), u64::from_le_bytes(out[40..48].try_into().unwrap()))
}

pub fn seek_end(fd: i32) -> i64 {
    // SAFETY: lseek
    unsafe { syscall(8, fd, 0i64, 2) as i64 }
}

/// The address, or -errno.
pub fn mmap(address: usize, length: usize, protection: c_int, flags: c_int, fd: i32, offset: u64) -> isize {
    // SAFETY: a new mapping, or one over memory the test mapped itself
    let got = unsafe { syscall(9, address, length, protection, flags, fd, offset) } as isize;
    if got == -1 { -(errno() as isize) } else { got }
}

pub fn munmap(address: isize, length: usize) -> i32 {
    // SAFETY: a mapping of the test
    unsafe { syscall(11, address, length) as i32 }
}

pub fn mremap(address: isize, old: usize, new: usize, flags: c_int) -> isize {
    // SAFETY: a mapping of the test
    unsafe { syscall(25, address, old, new, flags) as isize }
}

pub fn read(fd: i32, buffer: *mut c_void, length: usize) -> isize {
    // SAFETY: the kernel checks the buffer
    unsafe { syscall(0, fd, buffer, length) as isize }
}

/// poll for input.
pub fn poll_in(fd: i32, milliseconds: i32) -> bool {
    let mut entry = [fd, 1];
    // SAFETY: one struct pollfd (events in the low half, revents in the high half)
    let ready = unsafe { syscall(7, entry.as_mut_ptr(), 1u64, milliseconds) };
    ready == 1 && entry[1] >> 16 & 1 != 0
}
