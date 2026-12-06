//! A Windows program with Rust's standard library (and the MSVC runtime), run by DerpOS's PE loader
//! and by Windows itself. `hello-winstd size FILE` prints a file's size, `copy A B` copies a file.

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("size") => match std::fs::metadata(&args[2]) {
            Ok(m) => println!("{} is {} bytes", args[2], m.len()),
            Err(e) => println!("{}: {e}", args[2]),
        },
        Some("copy") => match std::fs::read(&args[2]).and_then(|data| std::fs::write(&args[3], &data).map(|()| data.len())) {
            Ok(n) => println!("copied {n} bytes"),
            Err(e) => println!("copy failed: {e}"),
        },
        // threads: each adds up a range into a shared counter under a mutex and sends its part through a channel
        Some("threads") => {
            use std::sync::{Arc, Mutex, mpsc};
            let count: u64 = args.get(2).and_then(|n| n.parse().ok()).unwrap_or(4);
            let shared = Arc::new(Mutex::new(0u64));
            let (sender, receiver) = mpsc::channel();
            let workers: Vec<_> = (0..count)
                .map(|i| {
                    let (shared, sender) = (shared.clone(), sender.clone());
                    std::thread::spawn(move || {
                        let part: u64 = (i * 1000..(i + 1) * 1000).sum();
                        *shared.lock().unwrap() += part;
                        sender.send(part).unwrap();
                        part
                    })
                })
                .collect();
            drop(sender);
            let joined: u64 = workers.into_iter().map(|w| w.join().unwrap()).sum();
            let received: u64 = receiver.iter().sum();
            println!("threads {count}: shared {}, joined {joined}, received {received}", shared.lock().unwrap());
        }
        _ => {
            let total: u32 = (1..=10).sum();
            let words: Vec<String> = args.iter().skip(1).map(|a| a.to_uppercase()).collect();
            println!("Hello from Rust std on Windows, sum {total}, args {words:?}");
        }
    }
}
