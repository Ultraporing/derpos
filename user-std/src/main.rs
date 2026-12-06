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
