//! The log of the `readonly` build: everything the console shows, written into `/log.bin` on the partition DerpOS
//! was started from. The file is made beforehand with a fixed size; only its own sectors are written, so no file
//! system structure on the stick ever changes. Other builds do nothing here.

use crate::part::Volume;
use crate::sync::{Lock, Mutex};

const SIZE: usize = 256 * 1024;

struct Buffer {
    bytes: [u8; SIZE],
    length: usize,
}

static BUFFER: Lock<Buffer> = Lock::new(Buffer { bytes: [0; SIZE], length: 0 });
/// The volume, the file's first sector, its sector count and how many bytes are on the stick.
static TARGET: Mutex<Option<(Volume, u64, u64, usize)>> = Mutex::new(None);

/// Takes one printed character; what does not fit any more is dropped.
pub fn record(c: char) {
    if !cfg!(feature = "readonly") {
        return;
    }
    let mut buffer = BUFFER.lock();
    let mut utf8 = [0; 4];
    let text = c.encode_utf8(&mut utf8).as_bytes();
    let at = buffer.length;
    if let Some(space) = buffer.bytes.get_mut(at..at + text.len()) {
        space.copy_from_slice(text);
        buffer.length += text.len();
    }
}

/// Finds the log file and opens the write lock for exactly its sectors.
pub fn start() {
    if !cfg!(feature = "readonly") {
        return;
    }
    let found = crate::settings::boot_partition()
        .ok_or("the boot partition is unknown")
        .and_then(|v| crate::fat32::contiguous_file(&v, "/log.bin").map(|(first, count)| (v, first, count)));
    match found {
        Ok((volume, first, count)) => {
            volume.allow_writes(first, count);
            *TARGET.lock() = Some((volume, first, count, 0));
            crate::println!("Log: /log.bin on the boot partition, {} KiB\n", count / 2);
            flush();
        }
        Err(e) => crate::println!("Log: none ({e})\n"),
    }
}

/// Writes what was printed since the last call.
pub fn flush() {
    let mut target = TARGET.lock();
    let Some((volume, first, count, written)) = target.as_mut() else { return };
    let mut sector = [0u8; 512];
    loop {
        let from = *written / 512 * 512;
        let length = {
            let buffer = BUFFER.lock();
            let end = buffer.length.min(from + 512);
            if end <= *written || (from / 512) as u64 >= *count {
                break;
            }
            sector.fill(0);
            sector[..end - from].copy_from_slice(&buffer.bytes[from..end]);
            end - from
        };
        if volume.write(*first + (from / 512) as u64, &sector).is_err() {
            return;
        }
        *written = from + length;
    }
    // The log has its own `Volume` (from its own scan), so an error told here is still told to every mounted one.
    let _ = volume.flush();
}
