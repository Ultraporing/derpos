//! The files of Linux's DRM drivers that programs use (`/dev/dri`, dma-buf, sync files): the calls into
//! lx/gpu/chardev.c. A file or a mapping that is dropped is only queued, since a drop may happen where no module may
//! be called; `drain` closes them.

use super::load::Symbols;
use super::threads::Layer;
use crate::sync::Lock;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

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
    fault: extern "sysv64" fn(u64, u64) -> i32,
    invalidate_start: extern "sysv64" fn(u64, u64, u64),
    invalidate_end: extern "sysv64" fn(u64, u64, u64),
    mm_gone: extern "sysv64" fn(u64),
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
/// The open files of card0, which can be DRM master. Changed with the modules' code entered only.
static CARDS: Lock<Vec<u64>> = Lock::new(Vec::new());
/// Switches of the screen whose masters are not dropped yet.
static LEAVING: AtomicU32 = AtomicU32::new(0);
const DROP_MASTER: u32 = 0x641F;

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
            fault: transmute::<usize, extern "sysv64" fn(u64, u64) -> i32>(address("lx_map_fault")?),
            invalidate_start: transmute::<usize, extern "sysv64" fn(u64, u64, u64)>(address("lx_mm_invalidate_start")?),
            invalidate_end: transmute::<usize, extern "sysv64" fn(u64, u64, u64)>(address("lx_mm_invalidate_end")?),
            mm_gone: transmute::<usize, extern "sysv64" fn(u64)>(address("lx_mm_gone")?),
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

/// A mapping of a file: what it shows is asked of the driver page by page (`fault`).
pub struct Mapping {
    pointer: u64,
    pub pages: u64,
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
        if pointer < 0 {
            return Err(pointer);
        }
        let file = File { pointer: pointer as u64, card: minor < 64 };
        if file.card {
            let mut cards = CARDS.lock();
            if cards.try_reserve(1).is_err() {
                return Err(-12); // ENOMEM; dropping `file` closes it
            }
            cards.push(file.pointer);
        }
        Ok(file)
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
        Ok(Mapping::adopt(pointer as u64, pages))
    }
}

impl Mapping {
    /// A mapping the drivers hand over, of `pages` pages.
    pub fn adopt(pointer: u64, pages: u64) -> Mapping {
        Mapping { pointer, pages }
    }

    pub fn pointer(&self) -> u64 {
        self.pointer
    }
}

/// What a driver's fault handler did: the page is there; it was busy and is to be asked again (Linux:
/// `VM_FAULT_NOPAGE` without a page, `VM_FAULT_RETRY`); there is none.
#[derive(Clone, Copy)]
pub enum Faulted {
    There,
    Again,
    Nothing,
}

/// The driver's fault handler for page `index` of the mapping at `mapping`.
pub fn fault(mapping: u64, index: u64) -> Faulted {
    const EAGAIN: i32 = -11;
    let Some(calls) = calls() else { return Faulted::Nothing };
    let _code = calls.layer.code_here();
    match (calls.fault)(mapping, index) {
        0 => Faulted::There,
        EAGAIN => Faulted::Again,
        _ => Faulted::Nothing,
    }
}

pub fn holds_processor() -> bool {
    super::threads::holds_processor()
}

/// The drivers' mmu notifiers hear that `[start, end)` of `mm` is about to change.
pub fn invalidate_start(mm: u64, start: u64, end: u64) -> bool {
    let Some(calls) = calls() else { return false };
    let _code = calls.layer.code_here();
    (calls.invalidate_start)(mm, start, end);
    true
}

pub fn invalidate_end(mm: u64, start: u64, end: u64) {
    let Some(calls) = calls() else { return };
    let _code = calls.layer.code_here();
    (calls.invalidate_end)(mm, start, end);
}

pub fn mm_gone(mm: u64) {
    let Some(calls) = calls() else { return };
    let _code = calls.layer.code_here();
    (calls.mm_gone)(mm);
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

/// The screen is about to go to another console or the desktop: `screen_lost` follows.
pub fn screen_changing() {
    LEAVING.fetch_add(1, Ordering::AcqRel);
}

/// Is a change of the screen under way? Then no file may become master.
pub fn changing() -> bool {
    LEAVING.load(Ordering::Acquire) != 0
}

/// Another console or the desktop has taken the screen: no program's file stays DRM master (it may ask again when its
/// console is back), and DerpOS's picture returns. In a thread of its own, since the caller may be a key handler.
pub fn screen_lost() {
    let done = || {
        LEAVING.fetch_sub(1, Ordering::AcqRel);
    };
    let Some(calls) = calls() else { return done() };
    if CARDS.lock().is_empty() {
        return done();
    }
    crate::task::spawn(move || {
        {
            let _code = calls.layer.code();
            let cards = CARDS.lock().clone();
            for card in cards {
                // closed while an earlier one slept: not ours any more
                if CARDS.lock().contains(&card) {
                    (calls.ioctl)(card, DROP_MASTER, 0);
                }
            }
        }
        restore();
        done();
    });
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
                    CARDS.lock().retain(|&c| c != file);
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
