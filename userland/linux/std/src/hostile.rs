//! `hello-std hostile`: asks for more than the program may have, in the ways that once stopped the kernel: every one
//! has to end in an error. Run it with a small `limits program`.

use std::ffi::{c_int, c_long, c_void};
use std::fs::File;
use std::io::Write;
use std::os::fd::AsRawFd;
use std::sync::{Arc, RwLock};

unsafe extern "C" {
    fn mmap(address: *mut c_void, length: usize, prot: c_int, flags: c_int, fd: c_int, offset: i64) -> *mut u8;
    fn syscall(number: c_long, ...) -> c_long;
}

const BRK: c_long = 12;
const MIB: usize = 1 << 20;

/// A `brk` that does not fit leaves nothing behind.
fn heap() {
    let at = |end: usize| unsafe { syscall(BRK, end) } as usize;
    let start = at(0);
    let refused = at(start + 1024 * MIB) == start;
    let after = at(start + 16 * MIB) == start + 16 * MIB;
    println!("hostile: brk {}", if refused && after { "gave back what did not fit" } else { "FAILED" });
}

/// Every open file is held in the kernel: they count against the program's memory.
fn files() {
    std::fs::write("held.bin", vec![7u8; MIB]).expect("held.bin");
    let mut held = Vec::new();
    let error = loop {
        match File::open("held.bin") {
            Ok(file) if held.len() < 1000 => held.push(file),
            Ok(_) => break None,
            Err(error) => break error.raw_os_error(),
        }
    };
    // a copy shares the contents: it takes nothing more
    let copied = held.first().is_some_and(|file| file.try_clone().is_ok());
    let refused = error == Some(12) && held.len() < 64 && copied;
    println!("hostile: open files {}", if refused { "are refused" } else { "FAILED" });
}

/// A mapping far longer than its file: only the file is read.
fn mapping() {
    let mut file = File::create("short.bin").expect("short.bin");
    file.write_all(b"short").expect("write");
    drop(file);
    let file = File::open("short.bin").expect("short.bin");
    let map = |length: usize| unsafe { mmap(std::ptr::null_mut(), length, 1, 2, file.as_raw_fd(), 0) };
    let long = map(32 * MIB);
    let right = long as isize > 0 && unsafe { *long == b's' && *long.add(32 * MIB - 1) == 0 };
    let huge = map(4096 * MIB) as isize == -1;
    println!("hostile: mapping {}", if right && huge { "stops at the file's end" } else { "FAILED" });
}

fn threads() {
    let gate = Arc::new(RwLock::new(()));
    let closed = gate.write().expect("gate");
    let mut started = Vec::new();
    while started.len() < 20_000 {
        let gate = gate.clone();
        let thread = std::thread::Builder::new().stack_size(64 * 1024).spawn(move || drop(gate.read()));
        match thread {
            Ok(thread) => started.push(thread),
            Err(_) => break,
        }
    }
    let refused = started.len() < 20_000;
    drop(closed);
    for thread in started {
        let _ = thread.join();
    }
    let again = std::thread::Builder::new().spawn(|| ()).is_ok_and(|t| t.join().is_ok());
    println!("hostile: threads {}", if refused && again { "are refused" } else { "FAILED" });
}

/// `hello-std firmware`: the folder of the firmware and its acceptance records are the user's, not a program's.
pub fn firmware_folder() {
    let _ = std::fs::create_dir("evil");
    let _ = std::fs::write("evil/r8169.accepted", "forged");
    let made = std::fs::create_dir("/firmware").is_ok() || std::fs::write("/firmware", "x").is_ok();
    let moved = std::fs::rename("evil", "/firmware").is_ok() || std::fs::rename("evil", "/FIRMWARE").is_ok();
    // and with a folder that is there: it cannot be moved out of the way or removed
    let _ = std::fs::create_dir("held");
    let taken = std::fs::rename("/held", "/firmware").is_ok() || std::fs::remove_dir("/firmware").is_ok();
    let record = std::fs::write("/firmware/r8169.accepted", "forged").is_ok();
    let refused = !made && !moved && !taken && !record && std::path::Path::new("evil").is_dir();
    println!("hostile: firmware folder {}", if refused { "is closed" } else { "FAILED" });
}

pub fn run() {
    heap();
    mapping();
    threads();
    files();
}
