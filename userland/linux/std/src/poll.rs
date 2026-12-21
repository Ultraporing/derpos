//! `hello-std poll`: poll, ppoll, select, pselect6, the current directory, openat, statx and pread on a big file.
//! Runs the same on Linux and on DerpOS.

use std::ffi::{c_char, c_int, c_long, c_void};

unsafe extern "C" {
    fn syscall(number: c_long, ...) -> c_long;
    fn pipe(fds: *mut c_int) -> c_int;
    fn poll(fds: *mut PollFd, count: u64, timeout: c_int) -> c_int;
    fn select(n: c_int, r: *mut [u64; 16], w: *mut [u64; 16], x: *mut [u64; 16], tv: *mut [i64; 2]) -> c_int;
    fn write(fd: c_int, buffer: *const c_void, length: usize) -> isize;
    fn close(fd: c_int) -> c_int;
    fn chdir(path: *const c_char) -> c_int;
    fn fchdir(fd: c_int) -> c_int;
    fn getcwd(buffer: *mut c_char, size: usize) -> *mut c_char;
    fn open(path: *const c_char, flags: c_int, ...) -> c_int;
    fn openat(dirfd: c_int, path: *const c_char, flags: c_int, ...) -> c_int;
    fn read(fd: c_int, buffer: *mut c_void, length: usize) -> isize;
    fn pread(fd: c_int, buffer: *mut c_void, length: usize, offset: i64) -> isize;
}

#[repr(C)]
#[derive(Clone, Copy)]
struct PollFd {
    fd: c_int,
    events: i16,
    revents: i16,
}

fn errno() -> i32 {
    std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
}

fn cwd() -> String {
    let mut buffer = [0 as c_char; 256];
    unsafe {
        if getcwd(buffer.as_mut_ptr(), 256).is_null() {
            return format!("error {}", errno());
        }
        std::ffi::CStr::from_ptr(buffer.as_ptr()).to_string_lossy().into_owned()
    }
}

pub fn run() {
    unsafe {
        let mut ends = [0 as c_int; 2];
        pipe(ends.as_mut_ptr());
        let mut entry = PollFd { fd: ends[0], events: 1, revents: 0 };
        let quiet = poll(&mut entry, 1, 30);
        println!("poll: empty pipe {} revents {}", quiet, entry.revents);
        let mut writer = PollFd { fd: ends[1], events: 4, revents: 0 };
        println!("poll: write end {} revents {}", poll(&mut writer, 1, 0), writer.revents);
        write(ends[1], b"x".as_ptr().cast(), 1);
        let loud = poll(&mut entry, 1, 1000);
        println!("poll: pipe with data {} revents {}", loud, entry.revents);
        let mut bad = PollFd { fd: 77, events: 1, revents: 0 };
        println!("poll: bad descriptor {} revents {}", poll(&mut bad, 1, 0), bad.revents);
        println!("poll: bad pointer {} errno {}", poll(8 as *mut PollFd, 1, 0), errno());
        println!("poll: too many entries {} errno {}", poll(&mut entry, 100_000, 0), errno());
        let zero = [0i64; 2];
        entry.revents = 0;
        println!("ppoll: {} revents {}", syscall(271, &mut entry as *mut PollFd, 1, &zero, 0usize, 8), entry.revents);
        println!(
            "ppoll: bad mask size {} errno {}",
            syscall(271, &mut entry as *mut PollFd, 1, &zero, &zero, 3),
            errno()
        );

        let mut set = [0u64; 16];
        set[0] = 1 << ends[0];
        let mut tv = [0i64, 1000];
        println!(
            "select: readable {} bit {}",
            select(ends[0] + 1, &mut set, std::ptr::null_mut(), std::ptr::null_mut(), &mut tv),
            set[0] >> ends[0] & 1
        );
        let mut set = [0u64; 16];
        set[0] = 1 << ends[1];
        println!(
            "select: writable {} bit {}",
            select(ends[1] + 1, std::ptr::null_mut(), &mut set, std::ptr::null_mut(), std::ptr::null_mut()),
            set[0] >> ends[1] & 1
        );
        let mut set = [0u64; 16];
        println!(
            "select: too many descriptors {} errno {}",
            select(5000, &mut set, std::ptr::null_mut(), std::ptr::null_mut(), &mut tv),
            errno()
        );
        let mut set = [0u64; 16];
        set[0] = 1 << 50;
        println!(
            "select: bad descriptor {} errno {}",
            select(51, &mut set, std::ptr::null_mut(), std::ptr::null_mut(), &mut tv),
            errno()
        );
        let mut idle = [0u64; 16];
        let mut empty = [0i64, 0];
        idle[0] = 1 << ends[1];
        read_drain(ends[0]);
        let mut again = [0u64; 16];
        again[0] = 1 << ends[0];
        println!(
            "select: drained pipe {}",
            select(ends[0] + 1, &mut again, std::ptr::null_mut(), std::ptr::null_mut(), &mut empty)
        );
        let mut pselect = [0u64; 16];
        pselect[0] = 1 << ends[1];
        let ts = [0i64, 0];
        let packed = [0usize, 8];
        println!(
            "pselect6: writable {}",
            syscall(270, ends[1] + 1, 0usize, &mut pselect as *mut [u64; 16], 0usize, &ts, &packed)
        );
        close(ends[1]);
        let mut hup = PollFd { fd: ends[0], events: 1, revents: 0 };
        poll(&mut hup, 1, 0);
        println!("poll: writer closed hangup {}", hup.revents & 0x10 != 0);
        close(ends[0]);

        // the current directory
        println!("cwd: start {}", cwd());
        let _ = std::fs::create_dir("subd");
        println!("cwd: chdir {} now {}", chdir(c"subd".as_ptr()), cwd());
        let up = open(c"../hello.txt".as_ptr(), 0);
        println!("cwd: open through .. {}", up >= 0);
        if up >= 0 {
            close(up);
        }
        println!("cwd: back {} now {}", chdir(c"..".as_ptr()), cwd());
        println!("cwd: missing {} errno {}", chdir(c"nothing".as_ptr()), errno());
        println!("cwd: a file {} errno {}", chdir(c"hello.txt".as_ptr()), errno());
        let mut small = [0 as c_char; 1];
        println!("cwd: tiny buffer null {} errno {}", getcwd(small.as_mut_ptr(), 1).is_null(), errno());

        // openat with a directory descriptor, fchdir, statx
        let dir = open(c"subd".as_ptr(), 0o200000);
        println!("openat: directory {}", dir >= 0);
        let mut text = [0u8; 32];
        let file = openat(dir, c"../hello.txt".as_ptr(), 0);
        let got = if file >= 0 { read(file, text.as_mut_ptr().cast(), 32) } else { -1 };
        println!("openat: read {} through the directory", got);
        println!("openat: bad directory {} errno {}", openat(999, c"hello.txt".as_ptr(), 0), errno());
        println!("fchdir: {} now {}", fchdir(dir), cwd());
        chdir(c"/".as_ptr());
        let mut stat = [0u64; 32];
        let r = syscall(332, -100, c"hello.txt".as_ptr(), 0, 0x7ffu32, &mut stat as *mut [u64; 32]);
        println!("statx: {} size {} regular {}", r, stat[5], (stat[3] >> 32) & 0xF000 == 0x8000);
        let mut stat = [0u64; 32];
        let fd = open(c"hello.txt".as_ptr(), 0);
        let r = syscall(332, fd as c_long, c"".as_ptr(), 0x1000, 0x7ffu32, &mut stat as *mut [u64; 32]);
        println!("statx: by descriptor {} size {}", r, stat[5]);
        let r = syscall(332, -100, c"nothing".as_ptr(), 0, 0x7ffu32, &mut stat as *mut [u64; 32]);
        println!("statx: missing {} errno {}", r, errno());
        let r = syscall(332, -100, c"hello.txt".as_ptr(), 0x40000, 0x7ffu32, &mut stat as *mut [u64; 32]);
        println!("statx: bad flags {} errno {}", r, errno());
        close(fd);
        if file >= 0 {
            close(file);
        }
        close(dir);
        let _ = std::fs::remove_dir("subd");
    }

    // pread beyond one MiB
    {
        use std::io::Write;
        use std::os::fd::AsRawFd;
        let mut file = std::fs::File::create("poll.tmp").unwrap();
        let chunk: Vec<u8> = (0..65536u32).map(|i| (i / 256 % 251) as u8).collect();
        for _ in 0..32 {
            file.write_all(&chunk).unwrap();
        }
        drop(file);
        let file = std::fs::File::open("poll.tmp").unwrap();
        let mut got = [0u8; 8];
        let at = 1_572_864 + 256 * 3; // 1.5 MiB in
        let n = unsafe { pread(file.as_raw_fd(), got.as_mut_ptr().cast(), 8, at) };
        let want = (((at as usize) % 65536) / 256 % 251) as u8;
        println!("pread: {} bytes at 1.5 MiB right {}", n, got.iter().all(|b| *b == want));
        let past = unsafe { pread(file.as_raw_fd(), got.as_mut_ptr().cast(), 8, 1 << 30) };
        println!("pread: past the end {}", past);
        drop(file);
        let _ = std::fs::remove_file("poll.tmp");
    }
    println!("poll: done");
}

unsafe fn read_drain(fd: c_int) {
    let mut sink = [0u8; 8];
    unsafe { read(fd, sink.as_mut_ptr().cast(), 8) };
}
