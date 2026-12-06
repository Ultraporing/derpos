//! A program with Rust's standard library, built for Linux with musl. It runs on
//! DerpOS and on Linux. `hello-std ls DIR` lists a directory, `hello-std size FILE`
//! prints a file's size.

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
                let (program, one, two) = (CString::new("musl.elf").unwrap(), CString::new("size").unwrap(), CString::new("hello.txt").unwrap());
                let argv = [program.as_ptr(), one.as_ptr(), two.as_ptr(), std::ptr::null()];
                unsafe { execv(program.as_ptr(), argv.as_ptr()) };
                unsafe { _exit(111) }
            }
            let done = unsafe { waitpid(second, &mut status, 0) };
            println!("fork: exec child finished {}, status {}", done == second, status >> 8);
        }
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
            let workers: Vec<_> = (1..=4u32)
                .map(|n| std::thread::spawn(move || unsafe { lanes(n as f32, 300_000) } as f64))
                .collect();
            let sums: Vec<f64> = workers.into_iter().map(|w| w.join().unwrap()).collect();
            println!("avx: sums {:?}", sums);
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
