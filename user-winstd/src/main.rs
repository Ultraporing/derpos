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
        _ => {
            let total: u32 = (1..=10).sum();
            let words: Vec<String> = args.iter().skip(1).map(|a| a.to_uppercase()).collect();
            println!("Hello from Rust std on Windows, sum {total}, args {words:?}");
        }
    }
}
