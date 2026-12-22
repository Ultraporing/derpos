//! `hello-winstd writes` (DerpOS only): run from `APP\` on a volume that looks like an installed Windows with the
//! user Anna. A program may change its own folder, the user profile and temp there, nothing else (#77).

use std::fs;
use std::io;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CopyFileW(from: *const u16, to: *const u16, fail_if_exists: i32) -> i32;
}

fn said(result: io::Result<()>) -> String {
    match result {
        Ok(()) => String::from("ok"),
        Err(e) => format!("error {}", e.raw_os_error().unwrap_or(-1)),
    }
}

pub fn run() {
    let write = |path: &str| said(fs::write(path, "x"));
    println!("own folder: {}", write("C:\\APP\\SAVE.TXT"));
    println!("profile: {}", write("C:\\Users\\Anna\\PREF.TXT"));
    println!("temp: {}", write("C:\\Windows\\Temp\\T.TXT"));
    println!("root: {}", write("C:\\NEW.TXT"));
    println!("system: {}", write("C:\\Windows\\System32\\NEW.DLL"));
    println!("another user: {}", write("C:\\Users\\Bob\\NEW.TXT"));
    println!("dot dot: {}", write("C:\\APP\\..\\NEW.TXT"));
    println!("hive: {}", write("C:\\Users\\Anna\\NTUSER.DAT"));
    println!("open: {}", said(fs::OpenOptions::new().write(true).open("C:\\KEEP.TXT").map(drop)));
    println!("remove: {}", said(fs::remove_file("C:\\KEEP.TXT")));
    println!("rename out: {}", said(fs::rename("C:\\APP\\SAVE.TXT", "C:\\SAVE.TXT")));
    println!("rename in: {}", said(fs::rename("C:\\KEEP.TXT", "C:\\APP\\KEEP.TXT")));
    let wide = |p: &str| -> Vec<u16> { p.encode_utf16().chain([0]).collect() };
    let (from, to) = (wide("C:\\APP\\SAVE.TXT"), wide("C:\\NOCOPY.TXT"));
    // SAFETY: two strings that end in a zero
    let copied = unsafe { CopyFileW(from.as_ptr(), to.as_ptr(), 1) };
    println!("copy out: {}", said(if copied == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }));
    println!("folder: {}", said(fs::create_dir("C:\\NEWDIR")));
    println!("folder inside: {}", said(fs::create_dir("C:\\APP\\DATA")));
    println!("writes: done");
}
