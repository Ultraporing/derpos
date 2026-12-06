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
        _ => {
            let v: Vec<u64> = (1..=10).collect();
            let s: u64 = v.iter().sum();
            println!("Hello from Rust std on DerpOS, sum {s}, args {:?}", args);
        }
    }
}
