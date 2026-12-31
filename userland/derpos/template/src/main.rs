//! A native DerpOS test program (docs/sdk.md): copy this folder, change the checks, then
//! `cargo build --release` here and run the program in DerpOS with `testreport derptest.elf`.

#![no_std]
#![no_main]

use derpos::alloc::{format, vec::Vec};
use derpos::sync::{Arc, Mutex};
use derpos::{fs, net, test, thread, time};

derpos::main!(main);

fn main() -> i32 {
    // the words after the program's name, e.g. `testreport` runs it without any
    for word in derpos::args().skip(1) {
        derpos::println!("argument: {word}");
    }
    test::check("memory", memory());
    test::check("files", files().is_ok_and(|same| same));
    test::check("threads", threads());
    test::check("sockets", sockets().is_ok_and(|same| same));
    test::check("clock", clock());
    test::finish()
}

fn memory() -> bool {
    let numbers: Vec<u64> = (0..100_000).collect();
    let texts: Vec<_> = (0..1000).map(|i| format!("text {i}")).collect();
    numbers.iter().sum::<u64>() == 4_999_950_000 && texts[999] == "text 999"
}

/// Writes a file into the current folder, reads it back and removes it again.
fn files() -> derpos::sys::Result<bool> {
    fs::write("derptest.tmp", b"written by derptest")?;
    let read = fs::read_all("derptest.tmp")?;
    fs::remove("derptest.tmp")?;
    Ok(read == b"written by derptest" && fs::File::open("derptest.tmp").is_err())
}

fn threads() -> bool {
    let total = Arc::new(Mutex::new(0u64));
    let workers: Vec<_> = (1..=4u64)
        .filter_map(|worker| {
            let total = Arc::clone(&total);
            thread::spawn(move || {
                for _ in 0..1000 {
                    *total.lock() += worker;
                }
                worker
            })
            .ok()
        })
        .collect();
    let joined: u64 = workers.into_iter().map(|w| w.join()).sum();
    joined == 10 && *total.lock() == 10_000
}

/// Sends a message to itself over 127.0.0.1.
fn sockets() -> derpos::sys::Result<bool> {
    let listener = net::TcpListener::bind(net::LOCALHOST, 7777)?;
    let server = thread::spawn(move || -> derpos::sys::Result<()> {
        let mut connection = listener.accept()?;
        let mut buffer = [0u8; 4];
        let n = connection.read(&mut buffer)?;
        connection.write_all(&buffer[..n])
    })?;
    let mut client = net::TcpStream::connect(net::LOCALHOST, 7777)?;
    client.write_all(b"ping")?;
    let mut answer = [0u8; 4];
    let n = client.read(&mut answer)?;
    server.join()?;
    Ok(&answer[..n] == b"ping")
}

fn clock() -> bool {
    let before = time::uptime_ms();
    time::sleep_ms(50);
    time::uptime_ms() >= before + 40
}
