//! A program with Rust's standard library, built for Linux with musl. It runs on
//! DerpOS and on Linux. `hello-std ls DIR` lists a directory, `hello-std size FILE`
//! prints a file's size.

mod distro;
mod dri;
mod epoll;
mod exec;
mod faults;
mod hostile;
mod isa;
mod local;
mod memfd;
mod mm;
mod net;
mod ping;
mod poll;
mod power;
mod sample;
mod sys;
mod trace;
mod wayland;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("ls") => {
            let mut entries: Vec<_> = std::fs::read_dir(args.get(2).map_or(".", String::as_str))
                .expect("cannot read the directory")
                .map(|e| {
                    let e = e.unwrap();
                    let (is_dir, size) = e.metadata().map(|m| (m.is_dir(), m.len())).unwrap_or((false, 0));
                    format!("{} {} {}", if is_dir { "dir " } else { "file" }, size, e.file_name().to_string_lossy())
                })
                .collect();
            entries.sort();
            for line in &entries {
                println!("{line}");
            }
            println!("{} entries", entries.len());
        }
        Some("sleep") => {
            let seconds: u64 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(1);
            println!("sleeping {seconds} s");
            std::thread::sleep(std::time::Duration::from_secs(seconds));
            println!("awake");
        }
        Some("size") => match std::fs::metadata(&args[2]) {
            Ok(m) => println!("{} is {} bytes", args[2], m.len()),
            Err(e) => println!("{}: {e}", args[2]),
        },
        Some("fork") => {
            use std::ffi::{CString, c_char};
            unsafe extern "C" {
                fn fork() -> i32;
                fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
                fn execv(path: *const c_char, argv: *const *const c_char) -> i32;
                fn _exit(code: i32) -> !;
            }
            let mut value = 1;
            let child = unsafe { fork() };
            if child == 0 {
                value = 99; // only the child's copy changes
                println!("child sees {value}");
                unsafe { _exit(7) }
            }
            let mut status = 0;
            let done = unsafe { waitpid(child, &mut status, 0) };
            println!("fork: parent value {value}, waited {}, status {}", done == child, status >> 8);
            let second = unsafe { fork() };
            if second == 0 {
                let (program, one, two) = (
                    CString::new("musl.elf").unwrap(),
                    CString::new("size").unwrap(),
                    CString::new("hello.txt").unwrap(),
                );
                let argv = [program.as_ptr(), one.as_ptr(), two.as_ptr(), std::ptr::null()];
                unsafe { execv(program.as_ptr(), argv.as_ptr()) };
                unsafe { _exit(111) }
            }
            let done = unsafe { waitpid(second, &mut status, 0) };
            println!("fork: exec child finished {}, status {}", done == second, status >> 8);
        }
        Some("distro") => distro::run(),
        Some("exec") => std::process::exit(exec::run(&args[2..])),
        Some("trace") if args.get(2).is_some() => std::process::exit(23),
        Some("trace") => trace::run(),
        Some("sample") => sample::run(args.get(2).is_some()),
        Some("sockets") => {
            let sink = args.get(4).and_then(|s| s.parse().ok()).unwrap_or(0);
            net::sockets(args[2].parse().unwrap(), args[3].parse().unwrap(), sink)
        }
        Some("unixsock") => net::unix(),
        Some("ping") => ping::run(),
        Some("loopback") => local::run(),
        Some("tmpstat") => local::tmpstat(),
        Some("lend") => local::lend(args[2].parse().unwrap()),
        Some("borrow") => local::borrow(args[2].parse().unwrap()),
        Some("serve") => net::serve(args.get(2).and_then(|s| s.parse().ok()).unwrap_or(8080)),
        Some("procs") => net::procs(),
        Some("sys") => sys::run(),
        Some("faults") => faults::run(),
        Some("poll") => poll::run(),
        Some("epoll") => epoll::run(),
        Some("mm") => mm::run(),
        Some("hostile") => hostile::run(),
        Some("firmware") => hostile::firmware_folder(),
        Some("dri") => dri::run(args.get(2).map(String::as_str)),
        Some("isa") => isa::run(),
        Some("power") => power::run(),
        Some("memfd") => memfd::run(),
        Some("wayland") => wayland::run(args.get(2).map(String::as_str)),
        Some("perf-exec") => isa::perf::after_exec(),
        Some("avx") => {
            #[target_feature(enable = "avx")]
            fn lanes(step: f32, rounds: u32) -> f32 {
                use std::arch::x86_64::*;
                unsafe {
                    let mut sum = _mm256_setzero_ps();
                    let add = _mm256_set1_ps(step);
                    for _ in 0..rounds {
                        sum = _mm256_add_ps(sum, add);
                    }
                    let mut out = [0f32; 8];
                    _mm256_storeu_ps(out.as_mut_ptr(), sum);
                    out.iter().sum()
                }
            }
            if !is_x86_feature_detected!("avx") {
                println!("avx: not available");
                return;
            }
            // each thread keeps its own vector registers over many task switches
            let workers: Vec<_> =
                (1..=4u32).map(|n| std::thread::spawn(move || unsafe { lanes(n as f32, 300_000) } as f64)).collect();
            let sums: Vec<f64> = workers.into_iter().map(|w| w.join().unwrap()).collect();
            println!("avx: sums {:?}", sums);
        }
        Some("pipe") => {
            use std::ffi::{CString, c_char, c_void};
            unsafe extern "C" {
                fn pipe(fds: *mut i32) -> i32;
                fn fork() -> i32;
                fn dup2(old: i32, new: i32) -> i32;
                fn close(fd: i32) -> i32;
                fn read(fd: i32, buffer: *mut c_void, length: usize) -> isize;
                fn write(fd: i32, buffer: *const c_void, length: usize) -> isize;
                fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
                fn execv(path: *const c_char, argv: *const *const c_char) -> i32;
                fn _exit(code: i32) -> !;
            }
            let mut fds = [0i32; 2];
            unsafe { pipe(fds.as_mut_ptr()) };
            let child = unsafe { fork() };
            if child == 0 {
                // the child's output goes into the pipe, also after execv
                unsafe {
                    dup2(fds[1], 1);
                    close(fds[0]);
                    close(fds[1]);
                }
                let (program, one, two) = (
                    CString::new("musl.elf").unwrap(),
                    CString::new("size").unwrap(),
                    CString::new("hello.txt").unwrap(),
                );
                let argv = [program.as_ptr(), one.as_ptr(), two.as_ptr(), std::ptr::null()];
                unsafe { execv(program.as_ptr(), argv.as_ptr()) };
                unsafe { _exit(111) }
            }
            unsafe { close(fds[1]) };
            let mut text = Vec::new();
            let mut buffer = [0u8; 16]; // small, so that reading takes several rounds
            loop {
                let n = unsafe { read(fds[0], buffer.as_mut_ptr().cast(), buffer.len()) };
                if n <= 0 {
                    break; // end: the child has closed its end
                }
                text.extend_from_slice(&buffer[..n as usize]);
            }
            let mut status = 0;
            unsafe { waitpid(child, &mut status, 0) };
            println!("pipe: got {:?}, status {}", String::from_utf8_lossy(&text).trim_end(), status >> 8);
            // a write to a pipe nobody reads fails
            let mut broken = [0i32; 2];
            unsafe { pipe(broken.as_mut_ptr()) };
            unsafe { close(broken[0]) };
            let n = unsafe { write(broken[1], b"x".as_ptr().cast(), 1) };
            println!("pipe: write without reader {}", n);
        }
        Some("bench") => {
            use std::ffi::c_void;
            unsafe extern "C" {
                fn getpid() -> i32;
                fn fstat(fd: i32, buffer: *mut c_void) -> i32;
                fn sched_yield() -> i32;
            }
            let rounds = 200_000u32;
            let mut stat = [0u8; 144];
            let time = |name: &str, mut call: Box<dyn FnMut()>| {
                let start = std::time::Instant::now();
                for _ in 0..rounds {
                    call();
                }
                let each = start.elapsed().as_nanos() / rounds as u128;
                println!("bench: {name} {each} ns");
            };
            time(
                "getpid (no lock)",
                Box::new(|| {
                    unsafe { getpid() };
                }),
            );
            time(
                "sched_yield (no lock)",
                Box::new(|| {
                    unsafe { sched_yield() };
                }),
            );
            time(
                "fstat (process lock)",
                Box::new(move || {
                    unsafe { fstat(1, stat.as_mut_ptr().cast()) };
                }),
            );
            let reads = 100u32;
            let start = std::time::Instant::now();
            for _ in 0..reads {
                std::fs::read("hello.txt").unwrap();
            }
            println!("bench: open+read+close of a file {} us", start.elapsed().as_micros() / reads as u128);
        }
        Some("signal") => {
            use std::sync::atomic::{AtomicU32, Ordering};
            static HITS: AtomicU32 = AtomicU32::new(0);
            unsafe extern "C" {
                fn signal(number: i32, handler: extern "C" fn(i32)) -> usize;
                fn kill(pid: i32, number: i32) -> i32;
                fn getpid() -> i32;
                fn fork() -> i32;
                fn pause() -> i32;
                fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
                fn _exit(code: i32) -> !;
            }
            extern "C" fn count(_: i32) {
                HITS.fetch_add(1, Ordering::SeqCst);
            }
            extern "C" fn leave(_: i32) {
                unsafe { _exit(5) }
            }
            unsafe {
                signal(10, count);
                kill(getpid(), 10);
                kill(getpid(), 10);
            }
            println!("signal: handler ran {} times", HITS.load(Ordering::SeqCst));
            let mut status = 0;
            let child = unsafe { fork() };
            if child == 0 {
                loop {
                    unsafe { pause() };
                }
            }
            unsafe {
                kill(child, 15);
                waitpid(child, &mut status, 0);
            }
            println!("signal: child ended by signal {}", status & 0x7f);
            let second = unsafe { fork() };
            if second == 0 {
                unsafe { signal(12, leave) };
                loop {
                    unsafe { pause() };
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(300)); // the child installs its handler
            unsafe {
                kill(second, 12);
                waitpid(second, &mut status, 0);
            }
            println!("signal: handler in the child, status {}", status >> 8);
        }
        Some("threads") => {
            use std::sync::{Arc, Mutex, mpsc};
            let total = Arc::new(Mutex::new(0u64));
            let (tx, rx) = mpsc::channel();
            let workers: Vec<_> = (0..4u64)
                .map(|n| {
                    let (total, tx) = (total.clone(), tx.clone());
                    std::thread::spawn(move || {
                        let part: u64 = (n * 1000 + 1..=n * 1000 + 1000).sum();
                        *total.lock().unwrap() += part;
                        tx.send(n).unwrap();
                        part
                    })
                })
                .collect();
            drop(tx);
            let joined: u64 = workers.into_iter().map(|w| w.join().unwrap()).sum();
            let mut seen: Vec<u64> = rx.iter().collect();
            seen.sort();
            println!("threads: total {} joined {} seen {:?}", total.lock().unwrap(), joined, seen);
        }
        _ => {
            let v: Vec<u64> = (1..=10).collect();
            let s: u64 = v.iter().sum();
            println!("Hello from Rust std on DerpOS, sum {s}, args {:?}", args);
        }
    }
}
