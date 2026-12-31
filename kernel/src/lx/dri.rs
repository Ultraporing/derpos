//! The files of Linux's DRM drivers that programs use (`/dev/dri`, dma-buf, sync files): the calls into
//! lx/gpu/chardev.c. A file or a mapping that is dropped is only queued, since a drop may happen where no module may
//! be called; `drain` closes them.

use super::load::Symbols;
use super::threads::Layer;
use crate::sync::Lock;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Copy)]
struct Calls {
    layer: Layer,
    open: extern "sysv64" fn(u32) -> i64,
    put: extern "sysv64" fn(u64),
    ioctl: extern "sysv64" fn(u64, u32, u64) -> i64,
    read: extern "sysv64" fn(u64, u64, u64) -> i64,
    poll: extern "sysv64" fn(u64) -> u32,
    seek: extern "sysv64" fn(u64, i64, u32) -> i64,
    mmap: extern "sysv64" fn(u64, u64, u64, u32) -> i64,
    frames: extern "sysv64" fn(u64) -> *const u64,
    unmap: extern "sysv64" fn(u64),
    restore: extern "sysv64" fn(),
}

static CALLS: Lock<Option<Calls>> = Lock::new(None);

enum Dead {
    File(u64),
    /// A file of card0: DerpOS's picture comes back after it.
    Card(u64),
    Mapping(u64),
}

static DEAD: Lock<Vec<Dead>> = Lock::new(Vec::new());
static SOME_DEAD: AtomicBool = AtomicBool::new(false);

fn bury(dead: Dead) {
    DEAD.lock().push(dead);
    SOME_DEAD.store(true, Ordering::Release);
}

/// Finds the entry points once the modules run.
pub fn connect(layer: Layer, symbols: &Symbols) -> Result<(), &'static str> {
    let address = |name: &str| symbols.get(name).map(|&a| a as usize).ok_or("the drivers' files are incomplete");
    // SAFETY: lx/derp.h declares these functions with these signatures
    unsafe {
        use core::mem::transmute;
        *CALLS.lock() = Some(Calls {
            layer,
            open: transmute::<usize, extern "sysv64" fn(u32) -> i64>(address("lx_dri_open")?),
            put: transmute::<usize, extern "sysv64" fn(u64)>(address("lx_file_put")?),
            ioctl: transmute::<usize, extern "sysv64" fn(u64, u32, u64) -> i64>(address("lx_file_ioctl")?),
            read: transmute::<usize, extern "sysv64" fn(u64, u64, u64) -> i64>(address("lx_file_read")?),
            poll: transmute::<usize, extern "sysv64" fn(u64) -> u32>(address("lx_file_poll")?),
            seek: transmute::<usize, extern "sysv64" fn(u64, i64, u32) -> i64>(address("lx_file_seek")?),
            mmap: transmute::<usize, extern "sysv64" fn(u64, u64, u64, u32) -> i64>(address("lx_file_mmap")?),
            frames: transmute::<usize, extern "sysv64" fn(u64) -> *const u64>(address("lx_map_frames")?),
            unmap: transmute::<usize, extern "sysv64" fn(u64)>(address("lx_map_close")?),
            restore: transmute::<usize, extern "sysv64" fn()>(address("lx_kms_restore")?),
        });
    }
    Ok(())
}

fn calls() -> Option<Calls> {
    *CALLS.lock()
}

/// One reference to a driver's `struct file`.
pub struct File {
    pointer: u64,
    card: bool,
}

/// A mapping of a file: the frames it shows stay until it is dropped.
pub struct Mapping {
    pointer: u64,
    pub frames: Vec<u64>,
}

impl File {
    /// A reference the drivers hand over (dma-buf, sync file).
    pub fn adopt(pointer: u64) -> File {
        File { pointer, card: false }
    }

    pub fn pointer(&self) -> u64 {
        self.pointer
    }

    /// card0 (minor 0) or renderD128.
    pub fn open(minor: u32) -> Result<File, i64> {
        let calls = calls().ok_or(-19i64)?; // ENODEV
        drain();
        let _code = calls.layer.code();
        let pointer = (calls.open)(minor);
        if pointer < 0 { Err(pointer) } else { Ok(File { pointer: pointer as u64, card: minor < 64 }) }
    }

    pub fn ioctl(&self, command: u32, argument: u64) -> i64 {
        let Some(calls) = calls() else { return -19 };
        let result = {
            let _code = calls.layer.code();
            (calls.ioctl)(self.pointer, command, argument)
        };
        drain();
        result
    }

    pub fn read(&self, address: u64, length: u64) -> i64 {
        let Some(calls) = calls() else { return -19 };
        let _code = calls.layer.code();
        (calls.read)(self.pointer, address, length)
    }

    pub fn poll(&self) -> u32 {
        let Some(calls) = calls() else { return 8 }; // POLLERR
        let _code = calls.layer.code();
        (calls.poll)(self.pointer)
    }

    pub fn seek(&self, offset: i64, whence: u32) -> i64 {
        let Some(calls) = calls() else { return -19 };
        let _code = calls.layer.code();
        (calls.seek)(self.pointer, offset, whence)
    }

    /// `pages` pages from page `page` of the file's offsets. The caller bounds `pages`.
    pub fn mmap(&self, pages: u64, page: u64, writable: bool) -> Result<Mapping, i64> {
        let calls = calls().ok_or(-19i64)?;
        let _code = calls.layer.code();
        let pointer = (calls.mmap)(self.pointer, pages * 4096, page, writable.into());
        if pointer < 0 {
            return Err(pointer);
        }
        // SAFETY: the mapping holds one frame for each page, in the modules' memory, which the identity map shows
        let frames = unsafe { core::slice::from_raw_parts((calls.frames)(pointer as u64), pages as usize) };
        Ok(Mapping { pointer: pointer as u64, frames: frames.to_vec() })
    }
}

impl Drop for File {
    fn drop(&mut self) {
        bury(if self.card { Dead::Card(self.pointer) } else { Dead::File(self.pointer) });
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        bury(Dead::Mapping(self.pointer));
    }
}

/// Gives the screen back to DerpOS's picture.
pub fn restore() {
    let Some(calls) = calls() else { return };
    {
        let _code = calls.layer.code();
        (calls.restore)();
    }
    crate::display::damage_all();
}

/// Closes what was dropped. Only where the thread may sleep and holds no lock of the kernel but its program's.
pub fn drain() {
    if !SOME_DEAD.swap(false, Ordering::AcqRel) {
        return;
    }
    let Some(calls) = calls() else { return };
    let dead = core::mem::take(&mut *DEAD.lock());
    let mut card = false;
    {
        let _code = calls.layer.code();
        for entry in dead {
            match entry {
                Dead::File(file) => (calls.put)(file),
                Dead::Card(file) => {
                    card = true;
                    (calls.put)(file);
                }
                Dead::Mapping(mapping) => (calls.unmap)(mapping),
            }
        }
    }
    if card {
        restore();
    }
}
