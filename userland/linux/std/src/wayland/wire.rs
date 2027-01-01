//! The Wayland wire format and the few system calls a client needs, without any library.

use std::collections::VecDeque;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::time::Duration;

unsafe extern "C" {
    fn syscall(number: i64, ...) -> i64;
}

const READ: i64 = 0;
const WRITE: i64 = 1;
const CLOSE: i64 = 3;
const MMAP: i64 = 9;
const SENDMSG: i64 = 46;
const RECVMSG: i64 = 47;
const FTRUNCATE: i64 = 77;
const PIPE2: i64 = 293;
const MEMFD_CREATE: i64 = 319;

#[repr(C)]
struct MessageHeader {
    name: u64,
    name_length: u64,
    vectors: *mut [u64; 2],
    count: u64,
    control: *mut u64,
    control_length: u64,
    flags: u64,
}

pub fn close(file: i32) {
    // SAFETY: closes a descriptor of this program
    unsafe { syscall(CLOSE, i64::from(file)) };
}

/// A pipe: the reading and the writing end.
pub fn pipe() -> Option<(i32, i32)> {
    let mut ends = [0i32; 2];
    // SAFETY: room for both
    (unsafe { syscall(PIPE2, ends.as_mut_ptr(), 0i64) } == 0).then_some((ends[0], ends[1]))
}

pub fn write_all(file: i32, data: &[u8]) {
    // SAFETY: the bytes of `data`
    unsafe { syscall(WRITE, i64::from(file), data.as_ptr(), data.len()) };
    close(file);
}

pub fn read_all(file: i32) -> Vec<u8> {
    let mut all = Vec::new();
    let mut piece = [0u8; 256];
    loop {
        // SAFETY: room in `piece`
        let n = unsafe { syscall(READ, i64::from(file), piece.as_mut_ptr(), piece.len()) };
        if n <= 0 {
            break;
        }
        all.extend_from_slice(&piece[..n as usize]);
    }
    close(file);
    all
}

/// The start of a memory file, read through a private mapping as libwayland's clients do.
pub fn read_start(file: i32, most: usize) -> Vec<u8> {
    // SAFETY: a new private mapping; only the part that is there is read
    let at = unsafe { syscall(MMAP, 0i64, most, 1i64, 2i64, i64::from(file), 0i64) };
    let text = if at == -1 {
        let mut piece = vec![0; most];
        // SAFETY: room in `piece`
        let n = unsafe { syscall(READ, i64::from(file), piece.as_mut_ptr(), most) };
        piece.truncate(n.max(0) as usize);
        piece
    } else {
        // SAFETY: lseek tells how long the file is
        let size = unsafe { syscall(8, i64::from(file), 0i64, 2i64) }.clamp(0, most as i64) as usize;
        // SAFETY: mapped above, and this long
        unsafe { std::slice::from_raw_parts(at as *const u8, size) }.to_vec()
    };
    close(file);
    text
}

/// Shared memory: a `memfd` and its mapping.
pub struct Memory {
    pub file: i32,
    at: *mut u32,
    length: usize,
}

impl Memory {
    pub fn new(length: usize) -> Option<Memory> {
        // SAFETY: a NUL ended name; then a size and a mapping for the new file
        unsafe {
            let file = syscall(MEMFD_CREATE, c"wayland".as_ptr(), 1i64);
            if file < 0 || syscall(FTRUNCATE, file, length) != 0 {
                return None;
            }
            let at = syscall(MMAP, 0i64, length, 3i64, 1i64, file, 0i64);
            (at != -1).then_some(Memory { file: file as i32, at: at as *mut u32, length })
        }
    }

    pub fn pixels(&mut self, count: usize) -> &mut [u32] {
        // SAFETY: within the mapping
        unsafe { std::slice::from_raw_parts_mut(self.at, count.min(self.length / 4)) }
    }
}

/// A request being built.
pub struct Message {
    data: Vec<u8>,
}

impl Message {
    pub fn new(object: u32, opcode: u16) -> Message {
        let mut data = object.to_le_bytes().to_vec();
        data.extend_from_slice(&u32::from(opcode).to_le_bytes());
        Message { data }
    }

    pub fn uint(mut self, value: u32) -> Message {
        self.data.extend_from_slice(&value.to_le_bytes());
        self
    }

    pub fn string(mut self, text: &str) -> Message {
        self = self.uint(text.len() as u32 + 1);
        self.data.extend_from_slice(text.as_bytes());
        self.data.push(0);
        self.data.resize(self.data.len().next_multiple_of(4), 0);
        self
    }

    pub fn finish(mut self) -> Vec<u8> {
        let word = u32::from_le_bytes(self.data[4..8].try_into().unwrap()) | (self.data.len() as u32) << 16;
        self.data[4..8].copy_from_slice(&word.to_le_bytes());
        self.data
    }
}

/// An event of the server.
pub struct Event {
    pub object: u32,
    pub opcode: u16,
    body: Vec<u8>,
}

impl Event {
    pub fn args(&self) -> Args<'_> {
        Args(&self.body)
    }
}

pub struct Args<'a>(&'a [u8]);

impl Args<'_> {
    pub fn uint(&mut self) -> u32 {
        let Some((word, rest)) = self.0.split_first_chunk::<4>() else { return 0 };
        self.0 = rest;
        u32::from_le_bytes(*word)
    }

    pub fn string(&mut self) -> String {
        let length = self.uint() as usize;
        let text = self.0.get(..length.saturating_sub(1)).unwrap_or_default();
        let text = String::from_utf8_lossy(text).into_owned();
        self.0 = self.0.get(length.next_multiple_of(4)..).unwrap_or_default();
        text
    }
}

pub struct Connection {
    socket: UnixStream,
    waiting: Vec<u8>,
    files: VecDeque<i32>,
}

impl Connection {
    pub fn open() -> Result<Connection, String> {
        let folder = std::env::var("XDG_RUNTIME_DIR").map_err(|_| "no XDG_RUNTIME_DIR")?;
        let name = std::env::var("WAYLAND_DISPLAY").unwrap_or_else(|_| "wayland-0".into());
        let socket = UnixStream::connect(format!("{folder}/{name}")).map_err(|e| format!("connect: {e}"))?;
        Ok(Connection { socket, waiting: Vec::new(), files: VecDeque::new() })
    }

    pub fn send_bytes(&mut self, data: &[u8], file: Option<i32>) {
        self.send_files(data, file.as_slice());
    }

    /// One `sendmsg`; true if it took the bytes.
    pub fn send_files(&mut self, data: &[u8], files: &[i32]) -> bool {
        let mut vector = [data.as_ptr() as u64, data.len() as u64];
        // cmsghdr: length, SOL_SOCKET, SCM_RIGHTS, the descriptors
        let mut control = vec![0u64; 2 + files.len().div_ceil(2)];
        control[0] = 16 + 4 * files.len() as u64;
        control[1] = 1 | 1 << 32;
        for (i, &file) in files.iter().enumerate() {
            control[2 + i / 2] |= (file as u64) << (32 * (i % 2));
        }
        let header = MessageHeader {
            name: 0,
            name_length: 0,
            vectors: &mut vector,
            count: 1,
            control: if files.is_empty() { std::ptr::null_mut() } else { control.as_mut_ptr() },
            control_length: if files.is_empty() { 0 } else { control[0] },
            flags: 0,
        };
        // SAFETY: the header and what it points to live through the call; MSG_NOSIGNAL
        let sent = unsafe { syscall(SENDMSG, i64::from(self.socket.as_raw_fd()), &header, 0x4000i64) };
        sent == data.len() as i64
    }

    /// Two ends of a socket that is no server's.
    pub fn pair() -> Option<(Connection, Connection)> {
        let (a, b) = UnixStream::pair().ok()?;
        let of = |socket| Connection { socket, waiting: Vec::new(), files: VecDeque::new() };
        Some((of(a), of(b)))
    }

    pub fn send(&mut self, message: Message) {
        self.send_bytes(&message.finish(), None);
    }

    pub fn send_with(&mut self, message: Message, file: i32) {
        self.send_bytes(&message.finish(), Some(file));
    }

    /// The oldest descriptor that came with an event.
    pub fn file(&mut self) -> Option<i32> {
        self.files.pop_front()
    }

    /// `false` once the server closed the connection.
    fn fill(&mut self) -> Result<bool, String> {
        let mut piece = [0u8; 4096];
        let mut vector = [piece.as_mut_ptr() as u64, piece.len() as u64];
        let mut control = [0u64; 16];
        let mut header = MessageHeader {
            name: 0,
            name_length: 0,
            vectors: &mut vector,
            count: 1,
            control: control.as_mut_ptr(),
            control_length: 128,
            flags: 0,
        };
        // SAFETY: room for the bytes and the control data
        let n = unsafe { syscall(RECVMSG, i64::from(self.socket.as_raw_fd()), &mut header, 0i64) };
        if n < 0 {
            return Err("nothing came".into());
        }
        if header.control_length >= 20 {
            let words: Vec<u32> = control.iter().flat_map(|w| [*w as u32, (*w >> 32) as u32]).collect();
            let count = (control[0].saturating_sub(16) / 4).min(16) as usize;
            self.files.extend(words[4..4 + count].iter().map(|&f| f as i32));
        }
        self.waiting.extend_from_slice(&piece[..n as usize]);
        Ok(n > 0)
    }

    /// The next event; an error after 30 s without one, and when the server hangs up.
    pub fn receive(&mut self) -> Result<Event, String> {
        loop {
            if self.waiting.len() >= 8 {
                let object = u32::from_le_bytes(self.waiting[0..4].try_into().unwrap());
                let word = u32::from_le_bytes(self.waiting[4..8].try_into().unwrap());
                let length = (word >> 16) as usize;
                if length >= 8 && self.waiting.len() >= length {
                    let body = self.waiting[8..length].to_vec();
                    self.waiting.drain(..length);
                    return Ok(Event { object, opcode: word as u16, body });
                }
            }
            if !self.fill()? {
                return Err("closed by the server".into());
            }
        }
    }

    /// Waits for the end of the connection after an error event: true if both came.
    pub fn refused(&mut self) -> bool {
        let _ = self.socket.set_read_timeout(Some(Duration::from_secs(10)));
        let mut error = false;
        loop {
            match self.receive() {
                Ok(event) => error |= (event.object, event.opcode) == (1, 0),
                Err(e) => return error && e.starts_with("closed"),
            }
        }
    }
}

/// `open` of a name in `/dev/shm` with O_CREAT and O_EXCL: true if this call made it.
pub fn create_new(path: &std::ffi::CStr) -> bool {
    // SAFETY: a NUL ended path
    let file = unsafe { syscall(2, path.as_ptr(), 0o302i64, 0o600i64) };
    if file >= 0 {
        close(file as i32);
    }
    file >= 0
}

pub fn unlink(path: &std::ffi::CStr) {
    // SAFETY: a NUL ended path
    unsafe { syscall(87, path.as_ptr()) };
}

pub fn truncate(file: i32, length: usize) {
    // SAFETY: a descriptor of this program
    unsafe { syscall(FTRUNCATE, i64::from(file), length) };
}
