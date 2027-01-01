//! `/dev/dri` for Linux programs: the card and render node of Linux's DRM driver (virtio-gpu under `display linux`)
//! with Linux's ABI. open, ioctl, read (events), poll, mmap of GEM and dumb buffers, and the dma-buf and sync file
//! descriptors the driver hands out. The driver does the work and checks the arguments; here are the descriptors, the
//! rights and the mappings. (docs/linux-drivers.md)

use super::*;

#[cfg(feature = "linux-drivers")]
use crate::lx::dri as drivers;
#[cfg(not(feature = "linux-drivers"))]
#[path = "dri_none.rs"]
mod drivers;
pub(super) use drivers::{Faulted, Mapping};

const DIRECTORY: &str = "/dev/dri";
const NODES: [(&str, u32); 2] = [("card0", 0), ("renderD128", 128)];
/// The inode numbers of the nodes: this plus the minor number.
const INODES: u64 = 0xD1D1_0000_0000;
/// The major number of DRM devices.
const MAJOR: u64 = 226;
const O_NONBLOCK: u64 = 0o4000;
const ENODEV: i64 = -19;
/// close and dup2 on a number that a call into a driver holds.
pub(super) const EBUSY: i64 = -16;
const EACCES: i64 = -13;
const EAGAIN_READ: i64 = -11;
const FIONBIO: u64 = 0x5421;
const FIOCLEX: u64 = 0x5451;
const FIONCLEX: u64 = 0x5450;
const SET_MASTER: u64 = 0x641E;
const DROP_MASTER: u64 = 0x641F;

/// An open file of the driver. Copies (dup, fork) share it.
pub(super) struct DriFile {
    /// None: a descriptor the driver has reserved and not filled yet.
    file: Option<drivers::File>,
    /// The device node's minor number; None for a dma-buf or a sync file.
    node: Option<u32>,
    pub nonblock: AtomicBool,
    /// May it be mapped writable: the file's `f_mode`.
    writable: bool,
    /// A dma-buf's or sync file's inode number; a reserved descriptor's thread.
    number: u64,
}

impl OpenFile {
    /// A number a call into a driver holds for a file that is not there yet (dri_calls.rs).
    pub(super) fn is_reserved(&self) -> bool {
        matches!(&self.special, Some(fds::Special::Dri(file)) if file.is_reserved())
    }
}

impl DriFile {
    /// Which of the poll `events` hold; errors and hangups are always told.
    pub fn ready(&self, events: i16) -> i16 {
        self.file.as_ref().map_or(0, |f| (f.poll() & (events as u16 as u32 | 0x18)) as i16)
    }

    /// A descriptor `thread`'s call into the driver has taken and not filled: only that call installs or releases it.
    #[cfg(feature = "linux-drivers")]
    pub(super) fn reserved(thread: u64) -> DriFile {
        DriFile { file: None, node: None, nonblock: AtomicBool::new(false), writable: false, number: thread }
    }

    #[cfg(feature = "linux-drivers")]
    pub(super) fn adopted(pointer: u64, writable: bool, inode: u64) -> DriFile {
        let file = Some(drivers::File::adopt(pointer));
        DriFile { file, node: None, nonblock: AtomicBool::new(false), writable, number: inode }
    }

    #[cfg(feature = "linux-drivers")]
    pub(super) fn reserved_by(&self, thread: u64) -> bool {
        self.file.is_none() && self.number == thread
    }

    /// Not yet a file: no descriptor to the program.
    pub(super) fn is_reserved(&self) -> bool {
        self.file.is_none()
    }

    #[cfg(feature = "linux-drivers")]
    pub(super) fn pointer(&self) -> u64 {
        self.file.as_ref().map_or(0, drivers::File::pointer)
    }
}

/// Are there device nodes? Only while Linux's driver runs the display.
fn present() -> bool {
    crate::display::linux::active()
}

fn minor_of(path: &str) -> Option<u32> {
    let name = path.strip_prefix(DIRECTORY)?.strip_prefix('/')?;
    NODES.iter().find(|n| n.0 == name).filter(|_| present()).map(|n| n.1)
}

/// The names in /dev/dri.
pub(super) fn listing(path: &str) -> Option<Vec<(String, u8, u64)>> {
    (path.trim_end_matches('/') == DIRECTORY && present())
        .then(|| NODES.iter().map(|n| (String::from(n.0), b'f', 0)).collect())
}

/// (mode, size, inode) of /dev/dri and its nodes, for stat.
pub(super) fn info(path: &str) -> Option<(u32, u64, u64)> {
    if path.trim_end_matches('/') == DIRECTORY && present() {
        return Some((0o040755, 0, INODES - 1));
    }
    minor_of(path).map(|minor| (0o020660, 0, INODES + minor as u64))
}

/// `st_rdev` for an inode number of `info` or `fd_info`; 0 for everything else.
pub(super) fn device_number(inode: u64) -> u64 {
    match NODES.iter().find(|n| INODES + n.1 as u64 == inode) {
        Some(n) => MAJOR << 8 | n.1 as u64,
        None => 0,
    }
}

/// The screen is about to be taken from the programs; `screen_lost` follows.
pub(crate) fn screen_changing() {
    drivers::screen_changing();
}

/// Another console or the desktop takes the screen from the programs.
pub(crate) fn screen_lost() {
    drivers::screen_lost();
}

/// Asks the driver for page `index` of `mapping` again (revoke.rs); false if it has none.
pub(super) fn fault(mapping: u64, index: u64) -> Faulted {
    drivers::fault(mapping, index)
}

/// Is the calling thread the drivers' one processor? Then no driver takes memory back behind it.
pub(super) fn holds_processor() -> bool {
    drivers::holds_processor()
}

/// mmu notifiers (mm.rs): true if a matching `invalidate_end` is due.
pub(super) fn invalidate_start(mm: u64, start: u64, end: u64) -> bool {
    drivers::invalidate_start(mm, start, end)
}

pub(super) fn invalidate_end(mm: u64, start: u64, end: u64) {
    drivers::invalidate_end(mm, start, end);
}

pub(super) fn mm_gone(mm: u64) {
    drivers::mm_gone(mm);
}

/// Closes what the programs dropped. Where the thread may sleep.
pub(super) fn drain() {
    drivers::drain();
}

impl Process {
    pub(super) fn dri_of(&mut self, descriptor: u64) -> Option<Arc<DriFile>> {
        match self.special_of(descriptor) {
            Some(fds::Special::Dri(file)) => Some(file),
            _ => None,
        }
    }

    /// Who may open a node. A program only runs within a session, so every one may render. Setting modes is for the
    /// program that has the screen: started in the foreground on the console that is shown, with no desktop.
    fn may_open(&self, minor: u32) -> bool {
        let shown = crate::console::home(crate::console::shown());
        minor != 0
            || (self.screen
                && !drivers::changing()
                && !crate::gui::active()
                && crate::console::home(task::console()) == shown)
    }

    /// open of a node: None if the path is none.
    pub(super) fn open_dri(&mut self, path: &str, flags: u64, free: usize) -> Option<i64> {
        let minor = minor_of(path)?;
        if flags & 3 > 2 {
            return Some(EINVAL);
        }
        // a 32 bit program's structures need the driver's compat layer, which is not built
        if self.compat_root != 0 {
            return Some(ENODEV);
        }
        if !self.may_open(minor) {
            return Some(EACCES);
        }
        // the driver may wait, and copies from programs take their locks: not with ours held
        self.own.unlock();
        let opened = drivers::File::open(minor);
        self.own.lock();
        let file = match opened {
            Ok(file) => file,
            Err(e) => return Some(e),
        };
        // the console may have been switched while the driver opened: the file, then master, goes again
        if !self.may_open(minor) {
            return Some(EACCES);
        }
        let file = DriFile {
            file: Some(file),
            node: Some(minor),
            nonblock: AtomicBool::new(flags & O_NONBLOCK != 0),
            writable: flags & 3 != 0,
            number: 0,
        };
        let free = self.files.iter().position(Option::is_none).unwrap_or(free.max(self.files.len()));
        Some(self.add_dri(file, free))
    }

    pub(super) fn add_dri(&mut self, file: DriFile, free: usize) -> i64 {
        if free >= crate::limits::open_files() {
            return EMFILE;
        }
        let open = OpenFile {
            pipe: None,
            device: None,
            path: String::new(),
            data: Arc::default(),
            at: Arc::default(),
            writing: false,
            dir: false,
            ranged: None,
            special: Some(fds::Special::Dri(Arc::new(file))),
        };
        self.add_file(Some(open), free)
    }

    pub(super) fn dri_ioctl(&mut self, descriptor: u64, file: &DriFile, request: u64, argument: u64) -> i64 {
        match request as u32 as u64 {
            FIONBIO => {
                let Some(on) = self.take::<4>(argument) else { return EFAULT };
                file.nonblock.store(on != [0; 4], Ordering::Release);
                return 0;
            }
            FIOCLEX | FIONCLEX => {
                self.close_on_exec(descriptor as i64, request as u32 as u64 == FIOCLEX);
                return 0;
            }
            _ => {}
        }
        let Some(driver) = &file.file else { return EBADF };
        // master is for the program whose console is shown, as at open
        if request as u32 as u64 == SET_MASTER && file.node == Some(0) && !self.may_open(0) {
            return EACCES;
        }
        self.own.unlock();
        let mut result = driver.ioctl(request as u32, argument);
        // switched away while the driver took the request: master goes back
        if request as u32 as u64 == SET_MASTER && result == 0 && file.node == Some(0) && !self.may_open(0) {
            driver.ioctl(DROP_MASTER as u32, 0);
            result = EACCES;
        }
        if request as u32 as u64 == DROP_MASTER && result == 0 && file.node == Some(0) {
            drivers::restore();
        }
        self.own.lock();
        match result {
            // ERESTARTSYS and its relatives, which no program sees
            -516..=-512 => EINTR,
            other => other,
        }
    }

    /// read of a node: the driver's events (a page flip has happened).
    pub(super) fn dri_read(&mut self, file: &DriFile, address: u64, length: u64) -> i64 {
        let Some(driver) = &file.file else { return EBADF };
        if file.node.is_none() {
            return EINVAL;
        }
        loop {
            self.own.unlock();
            let result = driver.read(address, length);
            self.own.lock();
            if result != EAGAIN_READ || file.nonblock.load(Ordering::Acquire) {
                return result;
            }
            if self.interrupted() {
                return EINTR;
            }
            self.sleep_unlocked(key(&*self.shared.events));
        }
    }

    pub(super) fn dri_seek(&mut self, file: &DriFile, offset: u64, whence: u64) -> i64 {
        match &file.file {
            Some(driver) if whence <= 4 => driver.seek(offset as i64, whence as u32),
            Some(_) => EINVAL,
            None => EBADF,
        }
    }

    /// (mode, size, inode) for fstat.
    pub(super) fn dri_stat(&mut self, file: &DriFile) -> (u32, u64, u64) {
        match (file.node, &file.file) {
            (Some(minor), _) => (0o020660, 0, INODES + minor as u64),
            (None, driver) => {
                // a number of its own, the same for every descriptor of the buffer
                // a dma-buf tells its size through llseek(SEEK_END), which moves nothing
                let size = driver.as_ref().map_or(0, |f| f.seek(0, 2).max(0) as u64);
                (0o100600, size, INODES + (1 << 34) + file.number)
            }
        }
    }

    /// mmap of a driver's buffer: shared, the frames are the driver's.
    pub(super) fn dri_mmap(
        &mut self,
        file: &DriFile,
        address: u64,
        pages: u64,
        protection: u64,
        flags: u64,
        offset: u64,
    ) -> i64 {
        if !matches!(flags & 0xF, 1 | 3) {
            return EINVAL; // a private copy of device memory is nothing a driver offers
        }
        if protection & 2 != 0 && !file.writable {
            return EACCES;
        }
        let Some(driver) = &file.file else { return EBADF };
        if !self.may_map_device(address, flags, pages) {
            return ENOMEM;
        }
        self.own.unlock();
        let mapping = driver.mmap(pages, offset / PAGE, file.writable);
        self.own.lock();
        match mapping {
            Ok(mapping) => self.map_device(address, flags, protection, file.writable, devmap::Backing::Driver(mapping)),
            Err(e) => e,
        }
    }
}
